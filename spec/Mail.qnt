// -*- mode: Bluespec; -*-
// Mail: messages between roles, their delivery and the waits for them.
//
// A message is posted to one recipient (a lead or a worker), delivered to it (an hc send to its terminal, or an input
// to its Agent SDK host), and read by it: with bnt inbox, or with a lead's bnt wait that prints the bodies and marks
// them read only after. A wait for messages holds the wait lock, and delivery leaves new messages to that wait instead
// of sending them. This module is the code after stage 20b (fc6fe3d).
//
// Actions and the Rust functions they stand for (docs/decisions/20261126-quint-spec.md):
//
// | action | Rust |
// |---|---|
// | Post(m) | message::insert_message (src/message.rs), from bnt post and bnt report |
// | DeliverPost(m) | deliver::deliver_posted -> deliver_to -> deliver_inner (src/deliver.rs) |
// | Redeliver(r) | deliver::redeliver -> deliver_inner (the watcher, the Stop hook's spawn_redeliver, the recheck child, sdk::after_idle) |
// | (inside both) | deliver_inner: wait::waiting_for_message, the reread (MessageState::Unread and was_sent), sdk::deliver with Passing { Passed, Kept }, send, record_all |
// | WaitStart(r) | wait::wait: try_wait_lock (src/wait.rs) |
// | WaitTake(r) | wait::wait: take_unread (records sent), then the lock goes when wait returns |
// | WaitTimeout(r) | wait::wait at its limit: deliver::deliver_lock, take_unread, then drop(lock) |
// | WaitPrint(r) | workercmd::cmd_wait: message::inbox_peek and emit_reason (src/workercmd.rs); a worker's wait prints the Got line |
// | WaitMark(r) | workercmd::cmd_wait: message::inbox_mark -> mark_read (a lead's wait only) |
// | WaitDie(r) | the wait's process ends before it prints (stdout fails, the shell is killed) |
// | LandStart(r) | bnt land (src/cli/land.rs): it holds the wait lock while it runs, as a wait does |
// | LandAct(r) | bnt land acts on a report (verify, reviewer, merge, the integration verify, sync): it passes the report by its ID and leaves it unread; the integration verify and the VERIFY of sync run in a child |
// | LandDone(r) | bnt land: the child of the long step ends |
// | LandPoll(r) | (LAND_BLOCKS_ON_SYNC only) the land waits inside sync to its end and does not look at messages |
// | LandTake(r) | bnt land: a message that is not a report it passes returns it (take_unread; the child of a long step goes on) |
// | LandEnd(r) | bnt land stops or ends (Stopped:, the final draft, its limit): take_unread, then it prints and marks as a lead's wait does |
// | Inbox(r) | bnt inbox: messageview::worker_inbox -> message::inbox_claim -> inbox_mark -> mark_read |
// | Withdraw(m) | message::withdraw -> withdraw_row -> set_withdrawn |
// | AgentStop(r) | hook::stop (src/hook.rs): blocks while unread and no wait lock, else the turn ends |
// | AgentStopAgain(r) | hook::stop in the turn after a block (stop_hook_active) with no newer unread: the turn ends with the messages unread, and deliver::hand_back makes the delivered ones undelivered again |
// | AgentTurn(r) | a turn the recipient starts by itself (a person types, a background task ends) |
// | HostPass(r) | the SDK host passes an input it kept at its idle (sdk-host/src/host.ts) |
// | AgentDie(r) | the recipient's terminal or host ends |
//
// What the model leaves out, and why (also in the decision record):
// - deliver_inner is one step. It runs under the recipient's delivery lock; the only other holder of that lock that
//   matters here is a wait at its limit (WaitTimeout), which is one step too. The hc calls between its reread and its
//   record are not split.
// - One terminal per role and job (context::latest_term); two rows of one role come only from bnt dev bind.
// - bnt inbox prints what it marked in the same process run by the agent; its output reaching the agent is assumed.
// - A wait in the background is not killed while its agent is idle (BG_WAIT_DIES drops this assumption).
// - An agent that ends its turn past a Stop block without reading is AgentStopAgain, a step of the environment counted
//   with the turns of MISS; an agent may do it every time the bound allows.
// - When a handed back message is delivered again is time (the intervals of deliver::next_due, never at once on an idle
//   event: deliver::Pending::at_once): the model has no clock of minutes, so Redeliver may run at any step; the code
//   and tests/robust.rs keep the timing.
// - Read and Done are one state, "read": mark_read of a kind that is done on read, mark_done (bnt done) and
//   mark_answered (bnt post answer) move a message that is no longer unread, and nothing here reads them apart.
// - The clock of UnreadReadWithinK follows message 1 only. The messages are alike until they are posted (their
//   recipient is chosen at init and they are posted in any order), so message 1 stands for any of them.
module Mail {
  // The recipients: "lead" (its wait prints bodies and marks them read) and "worker" (its wait prints only the Got line)
  const R: Set[str]
  // The messages
  const M: Set[int]
  // How many processes may die in one run (agents and waits together)
  const DEATHS: int
  // How many turns an agent may start by itself (the agent's misses: turns that are not caused by a delivery)
  const MISS: int
  // How many bnt wait calls in one run
  const WAITS: int
  // The bounds of the bounded properties (steps); -1 turns a clock off
  const K_MAIL: int
  const K_WAIT: int

  // Broken variants: each puts back a fault or adds a wait, to show that a property catches it (spec/expect.txt)
  // a lead's wait marks read when it takes the messages, before it prints them (the fault stage 20b0 fixed)
  const READ_BEFORE_PRINT: bool
  // a wait at its limit lets the wait lock go and then reads once more, outside the delivery lock (0237551)
  const UNLOCK_BEFORE_REREAD: bool
  // a wait in the background may be killed while its agent is idle (3rd chapter of stage 20a, item 3)
  const BG_WAIT_DIES: bool
  // delivery sends the messages it was given without reading them again
  const DELIVER_NO_REREAD: bool
  // an SDK input the host kept past the limit is deferred, not recorded as sent (the fault stage 20b5 fixed)
  const KEPT_DEFERRED: bool
  // Stop lets a continued turn end with sent messages unread and leaves them delivered (the fault this stage fixed)
  const NO_HAND_BACK: bool
  // a wait needs one more step (WaitSee) before it returns once a message is unread
  const SLOW_WAIT: bool
  // delivery to an idle terminal does not send (the recipient reads only in a turn it starts by itself)
  const LATE_SEND: bool
  // the lead may run bnt land (a call counted with WAITS)
  const LAND: bool
  // the land waits for the VERIFY of sync in its own process, to its end, without looking at messages (a land command)
  const LAND_BLOCKS_ON_SYNC: bool
  // the land marks a report read when it acts on it, before it prints it (a land command)
  const LAND_MARKS_EARLY: bool

  // MessageState (src/message.rs), with "none" before the post
  var st: int -> str
  // the recipient, chosen at init; the message is a report (bnt report) that a land acts on, chosen at init
  var rcpt: int -> str
  var rep: int -> bool
  // a deliveries row with result sent (deliver::was_sent)
  var sent: int -> bool
  // the post's own delivery has not run yet
  var pend: int -> bool
  // how many times delivery pushed the message to the recipient (an hc send or an SDK input)
  var pushes: int -> int
  // how many times a delivered message was handed back (deliver::hand_back: a returned row after its sent one)
  var backs: int -> int
  // the body reached the recipient's agent (bnt inbox or a lead's wait printed it)
  var inCtx: int -> bool
  // the recipient's agent: "idle", "working" or "gone"; its surface "term" or "sdk" (chosen at init)
  var agent: str -> str
  var surf: str -> str
  // the SDK host holds an input it has not passed yet (Kept)
  var hostq: str -> bool
  // the recipient's wait: "none", "loop" (waiting), "seen" and "reread" (only in the broken variants SLOW_WAIT and
  // UNLOCK_BEFORE_REREAD), "land" (a lead's bnt land runs), "got" (returned with messages, not printed), "shown" (a
  // lead's wait printed the bodies, not marked)
  var wph: str -> str
  // the messages a wait returned with or printed; in "land", the reports the land acted on
  var wset: str -> Set[int]
  // the land runs a long step (the integration verify, the VERIFY of sync) in a child
  var lsync: str -> bool
  // the wait lock (wait::WaitLock)
  var wlock: str -> bool
  // counters of the bounded environment
  var deaths: int
  var turns: int
  var waits: int
  // history: an hc send while the recipient's wait was waiting; a push of a withdrawn message
  var sendInWait: bool
  var pushedWithdrawn: bool
  // steps message 1 has been unread with its recipient alive; steps a wait has waited with a message unread
  var age: int
  var wage: str -> int

  pure val States = Set("none", "unread", "read", "withdrawn")
  pure val Agents = Set("idle", "working", "gone")
  pure val Phases = Set("none", "loop", "seen", "reread", "land", "got", "shown")
  // the phases that hold the wait lock and return on a message
  pure val Waiting = Set("loop", "seen", "land")

  def unreadTo(r: str): Set[int] = M.filter(m => rcpt.get(m) == r and st.get(m) == "unread")
  // the unread messages that make r's wait return: all of them, but a land passes the reports
  def wanted(r: str): Set[int] = if (wph.get(r) == "land") unreadTo(r).filter(m => not(rep.get(m))) else unreadTo(r)
  // the unread reports a land has not acted on yet
  def toAct(r: str): Set[int] = unreadTo(r).filter(m => rep.get(m) and not(wset.get(r).contains(m)))
  def alive(r: str): bool = agent.get(r) != "gone"

  // ---- delivery: deliver_inner for recipient r and the given messages, in one step ----
  action deliverInner(r: str, ids: Set[int]): bool = {
    // the reread: drop what was read, withdrawn or sent meanwhile
    val s = if (DELIVER_NO_REREAD) ids.filter(m => st.get(m) != "none")
            else ids.filter(m => st.get(m) == "unread" and not(sent.get(m)))
    val waiting = surf.get(r) == "term" and wlock.get(r)
    val push = s != Set() and alive(r) and (
      if (surf.get(r) == "sdk") agent.get(r) == "idle"
      else not(waiting) and agent.get(r) == "idle" and not(LATE_SEND)
    )
    // a push to an SDK host: Passed (the agent starts at once) or Kept (the host passes it at its idle)
    nondet kept = Set(false, true).oneOf()
    val keptNow = push and surf.get(r) == "sdk" and kept
    all {
      sent' = M.mapBy(m => sent.get(m) or (push and s.contains(m) and not(keptNow and KEPT_DEFERRED))),
      pushes' = M.mapBy(m => if (push and s.contains(m)) pushes.get(m) + 1 else pushes.get(m)),
      backs' = backs,
      agent' = if (push and not(keptNow)) agent.set(r, "working") else agent,
      hostq' = if (keptNow) hostq.set(r, true) else hostq,
      sendInWait' = (sendInWait or (push and surf.get(r) == "term" and Set("loop", "seen", "reread", "land").contains(wph.get(r)))),
      pushedWithdrawn' = (pushedWithdrawn or (push and s.exists(m => st.get(m) == "withdrawn"))),
    }
  }

  action keepMsgs = all { st' = st, inCtx' = inCtx }
  action keepWait = all { wph' = wph, wset' = wset, wlock' = wlock, waits' = waits, lsync' = lsync }
  action keepPush = all { sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn }
  action keepCounts = all { deaths' = deaths, turns' = turns }

  // ---- actions ----
  action Post(m: int): bool = all {
    st.get(m) == "none",
    st' = st.set(m, "unread"),
    pend' = pend.set(m, true),
    inCtx' = inCtx, agent' = agent,
    keepWait, keepPush, keepCounts,
  }

  action DeliverPost(m: int): bool = all {
    pend.get(m),
    pend' = pend.set(m, false),
    deliverInner(rcpt.get(m), Set(m)),
    keepMsgs, keepWait, keepCounts,
  }

  // a redelivery that can change something: the recipient is idle (the watcher on an idle event, the SDK host's idle)
  // and has a message that is unread and not sent; a terminal recipient also has no wait lock (else it would be
  // Waiting), and a delivery would send to it (not under LATE_SEND)
  action Redeliver(r: str): bool = {
    val ids = unreadTo(r).filter(m => not(sent.get(m)))
    all {
      ids != Set(),
      agent.get(r) == "idle",
      surf.get(r) == "sdk" or not(wlock.get(r)) and not(LATE_SEND),
      deliverInner(r, ids),
      pend' = pend,
      keepMsgs, keepWait, keepCounts,
    }
  }

  action WaitStart(r: str): bool = all {
    agent.get(r) == "working",
    wph.get(r) == "none",
    not(wlock.get(r)),
    waits < WAITS,
    wph' = wph.set(r, "loop"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, true),
    waits' = waits + 1,
    lsync' = lsync,
    keepMsgs, keepPush, keepCounts,
    agent' = agent, pend' = pend,
  }

  // take_unread: the unread messages, recorded as sent; wait returns and its lock goes
  action take(r: str, u: Set[int]): bool = all {
    sent' = M.mapBy(m => sent.get(m) or u.contains(m)),
    st' = if (READ_BEFORE_PRINT and r == "lead") M.mapBy(m => if (u.contains(m)) "read" else st.get(m)) else st,
    wph' = wph.set(r, if (u == Set()) "none" else "got"),
    wset' = wset.set(r, u),
    wlock' = wlock.set(r, false),
    lsync' = lsync.set(r, false),
    // a wait that returns with nothing: its Bash call ends, so a background wait's agent gets a turn too
    agent' = if (agent.get(r) == "idle") agent.set(r, "working") else agent,
    inCtx' = inCtx,
    pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn,
    waits' = waits, pend' = pend, keepCounts,
  }

  action WaitTake(r: str): bool = all {
    (wph.get(r) == "loop" and not(SLOW_WAIT)) or wph.get(r) == "seen",
    unreadTo(r) != Set(),
    take(r, unreadTo(r)),
  }

  // SLOW_WAIT only: the poll that sees a message does not return yet
  action WaitSee(r: str): bool = all {
    SLOW_WAIT,
    wph.get(r) == "loop",
    unreadTo(r) != Set(),
    wph' = wph.set(r, "seen"),
    wset' = wset, wlock' = wlock, waits' = waits, lsync' = lsync,
    keepMsgs, keepPush, keepCounts, agent' = agent, pend' = pend,
  }

  // the wait at its limit. Fixed: inside the delivery lock it reads once more, records, then lets the wait lock go
  action WaitTimeout(r: str): bool = all {
    (wph.get(r) == "loop" and (not(SLOW_WAIT) or unreadTo(r) == Set())) or wph.get(r) == "seen",
    if (UNLOCK_BEFORE_REREAD) all {
      wph' = wph.set(r, "reread"),
      wlock' = wlock.set(r, false),
      wset' = wset, waits' = waits, lsync' = lsync,
      keepMsgs, keepPush, keepCounts, agent' = agent, pend' = pend,
    } else take(r, unreadTo(r)),
  }

  action WaitReread(r: str): bool = all {
    wph.get(r) == "reread",
    take(r, unreadTo(r)),
  }

  // the wait's output reaches the agent (a background wait's end starts a turn). A lead's wait peeks the unread
  // messages again and prints their bodies; a worker's wait prints the IDs it took
  action WaitPrint(r: str): bool = all {
    wph.get(r) == "got",
    agent' = agent.set(r, "working"),
    if (r == "lead") {
      val shown = if (READ_BEFORE_PRINT) wset.get(r) else unreadTo(r)
      all {
        inCtx' = M.mapBy(m => inCtx.get(m) or shown.contains(m)),
        wph' = wph.set(r, "shown"),
        wset' = wset.set(r, shown),
      }
    } else all {
      inCtx' = inCtx,
      wph' = wph.set(r, "none"),
      wset' = wset.set(r, Set()),
    },
    st' = st, wlock' = wlock, waits' = waits, lsync' = lsync, keepPush, keepCounts, pend' = pend,
  }

  // inbox_mark: the shown messages that are still unread become read (or done by kind)
  action WaitMark(r: str): bool = all {
    wph.get(r) == "shown",
    st' = M.mapBy(m => if (wset.get(r).contains(m) and st.get(m) == "unread") "read" else st.get(m)),
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    inCtx' = inCtx, wlock' = wlock, waits' = waits, lsync' = lsync, agent' = agent, keepPush, keepCounts, pend' = pend,
  }

  action WaitDie(r: str): bool = all {
    wph.get(r) != "none",
    agent.get(r) == "working" or (BG_WAIT_DIES and alive(r)),
    deaths < DEATHS,
    deaths' = deaths + 1,
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, false),
    lsync' = lsync.set(r, false),
    waits' = waits, turns' = turns,
    keepMsgs, keepPush, agent' = agent, pend' = pend,
  }

  // ---- bnt land (a lead's): it holds the wait lock, acts on the reports and returns on any other message ----
  action LandStart(r: str): bool = all {
    LAND,
    r == "lead",
    agent.get(r) == "working",
    wph.get(r) == "none",
    not(wlock.get(r)),
    waits < WAITS,
    wph' = wph.set(r, "land"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, true),
    waits' = waits + 1,
    lsync' = lsync.set(r, false),
    keepMsgs, keepPush, keepCounts,
    agent' = agent, pend' = pend,
  }

  // it acts on an unread report (its steps, then a long step in a child); the report stays unread (by its ID), unless
  // LAND_MARKS_EARLY. A poll comes first: with a message it does not pass, the land returns (LandTake) instead
  action LandAct(r: str): bool = all {
    wph.get(r) == "land",
    not(lsync.get(r)),
    wanted(r) == Set(),
    toAct(r) != Set(),
    wset' = wset.set(r, wset.get(r).union(toAct(r))),
    lsync' = lsync.set(r, true),
    st' = if (LAND_MARKS_EARLY) M.mapBy(m => if (toAct(r).contains(m)) "read" else st.get(m)) else st,
    inCtx' = inCtx,
    wph' = wph, wlock' = wlock, waits' = waits,
    keepPush, keepCounts, agent' = agent, pend' = pend,
  }

  // the child of the long step ends (the land looks at it and at the messages each poll: a message comes first)
  action LandDone(r: str): bool = all {
    wph.get(r) == "land",
    lsync.get(r),
    wanted(r) == Set() or LAND_BLOCKS_ON_SYNC,
    lsync' = lsync.set(r, false),
    wph' = wph, wset' = wset, wlock' = wlock, waits' = waits,
    keepMsgs, keepPush, keepCounts, agent' = agent, pend' = pend,
  }

  // LAND_BLOCKS_ON_SYNC only: one more poll of the VERIFY of sync, inside the land, that does not look at messages
  action LandPoll(r: str): bool = all {
    LAND_BLOCKS_ON_SYNC,
    wph.get(r) == "land",
    lsync.get(r),
    keepMsgs, keepWait, keepPush, keepCounts, agent' = agent, pend' = pend,
  }

  // a message it does not pass returns the land (the child of a long step goes on; the next land picks it up)
  action LandTake(r: str): bool = all {
    wph.get(r) == "land",
    not(LAND_BLOCKS_ON_SYNC and lsync.get(r)),
    wanted(r) != Set(),
    take(r, unreadTo(r)),
  }

  // the land stops or ends with no long step running: it returns with the unread messages, the reports among them
  action LandEnd(r: str): bool = all {
    wph.get(r) == "land",
    not(lsync.get(r)),
    take(r, unreadTo(r)),
  }

  action Inbox(r: str): bool = all {
    agent.get(r) == "working",
    unreadTo(r) != Set(),
    st' = M.mapBy(m => if (unreadTo(r).contains(m)) "read" else st.get(m)),
    inCtx' = M.mapBy(m => inCtx.get(m) or unreadTo(r).contains(m)),
    agent' = agent, keepWait, keepPush, keepCounts, pend' = pend,
  }

  action Withdraw(m: int): bool = all {
    Set("unread", "read").contains(st.get(m)),
    st' = st.set(m, "withdrawn"),
    inCtx' = inCtx, agent' = agent, keepWait, keepPush, keepCounts, pend' = pend,
  }

  // the Stop hook: it blocks while a message is unread and no wait holds the lock; else the turn ends
  action AgentStop(r: str): bool = all {
    agent.get(r) == "working",
    unreadTo(r) == Set() or wlock.get(r),
    agent' = agent.set(r, "idle"),
    keepMsgs, keepWait, keepPush, keepCounts, pend' = pend,
  }

  // the turn after a block ends without reading (stop_hook_active, nothing newer than the block): Stop lets it end, and
  // the unread messages that were delivered are handed back (sent no longer holds; a redelivery reaches them again)
  action AgentStopAgain(r: str): bool = {
    val back = unreadTo(r).filter(m => sent.get(m) and not(NO_HAND_BACK))
    all {
      agent.get(r) == "working",
      unreadTo(r) != Set(),
      not(wlock.get(r)),
      turns < MISS,
      turns' = turns + 1,
      deaths' = deaths,
      agent' = agent.set(r, "idle"),
      sent' = M.mapBy(m => sent.get(m) and not(back.contains(m))),
      backs' = M.mapBy(m => if (back.contains(m)) backs.get(m) + 1 else backs.get(m)),
      pushes' = pushes, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn,
      keepMsgs, keepWait, pend' = pend,
    }
  }

  action AgentTurn(r: str): bool = all {
    agent.get(r) == "idle",
    turns < MISS,
    turns' = turns + 1,
    agent' = agent.set(r, "working"),
    deaths' = deaths,
    keepMsgs, keepWait, keepPush, pend' = pend,
  }

  action HostPass(r: str): bool = all {
    hostq.get(r),
    agent.get(r) == "idle",
    hostq' = hostq.set(r, false),
    agent' = agent.set(r, "working"),
    sent' = sent, pushes' = pushes, backs' = backs, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn,
    keepMsgs, keepWait, keepCounts, pend' = pend,
  }

  // a process that ends takes its wait with it (the wait lock is a flock) and the host's queue
  action AgentDie(r: str): bool = all {
    alive(r),
    deaths < DEATHS,
    deaths' = deaths + 1,
    agent' = agent.set(r, "gone"),
    hostq' = hostq.set(r, false),
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, false),
    lsync' = lsync.set(r, false),
    waits' = waits, turns' = turns,
    sent' = sent, pushes' = pushes, backs' = backs, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn,
    keepMsgs, pend' = pend,
  }

  // nothing is left to do: every message is posted, delivered by its post, and not unread for a live recipient, and no
  // wait runs. Only here may the run stay where it is; any other state with no action is a deadlock (a stuck message)
  val Finished = M.forall(m => st.get(m) != "none" and not(pend.get(m)) and (st.get(m) != "unread" or not(alive(rcpt.get(m)))))
    and R.forall(r => wph.get(r) == "none" and not(hostq.get(r)) or not(alive(r)))
  action Quiet: bool = all {
    Finished,
    keepMsgs, keepWait, keepPush, keepCounts, agent' = agent, pend' = pend,
  }

  // The steps the system owes a message, in one predicate: the post's own delivery, a redelivery, the wait's steps,
  // the agent's inbox and turn end, the host's pass (the steps of the environment, such as a post, a withdrawal, a
  // turn the agent starts by itself or a death, may happen but are not owed). Stuck: none of them can happen, and the
  // run is not finished (the explicit search runs with deadlock checking off, so the bounded properties name it)
  val CanStep = Finished or R.exists(r => {
    val u = unreadTo(r)
    val ph = wph.get(r)
    val ag = agent.get(r)
    M.exists(m => rcpt.get(m) == r and pend.get(m))
    or (u.exists(m => not(sent.get(m))) and ag == "idle" and (surf.get(r) == "sdk" or not(wlock.get(r)) and not(LATE_SEND)))
    or ph != "none"
    or ag == "working"
    or (hostq.get(r) and ag == "idle")
  })
  val Stuck = not(CanStep)

  // ---- init and step ----
  action initWith(t: int -> str, s: str -> str): bool = initLand(t, M.mapBy(m => false), s)

  action initLand(t: int -> str, k: int -> bool, s: str -> str): bool = all {
    st' = M.mapBy(m => "none"),
    rcpt' = t,
    rep' = k,
    sent' = M.mapBy(m => false),
    pend' = M.mapBy(m => false),
    pushes' = M.mapBy(m => 0),
    backs' = M.mapBy(m => 0),
    inCtx' = M.mapBy(m => false),
    agent' = R.mapBy(r => "idle"),
    surf' = s,
    hostq' = R.mapBy(r => false),
    wph' = R.mapBy(r => "none"),
    wset' = R.mapBy(r => Set()),
    wlock' = R.mapBy(r => false),
    lsync' = R.mapBy(r => false),
    deaths' = 0, turns' = 0, waits' = 0,
    sendInWait' = false, pushedWithdrawn' = false,
    age' = 0,
    wage' = R.mapBy(r => 0),
  }

  action init = {
    nondet t = setOfMaps(M, R).oneOf()
    nondet s = setOfMaps(R, Set("term", "sdk")).oneOf()
    nondet k = setOfMaps(M, if (LAND) Set(false, true) else Set(false)).oneOf()
    initLand(t, k, s)
  }

  // the clocks, counted in the steps of one recipient (steps of the other recipient run beside them and add no wait):
  // a message ages while it is unread and its recipient lives; a wait ages while it waits with a message unread, and
  // starts again from 0 when it is not waiting. They stop at K + 1, so that the state stays finite
  action tick(r: str): bool = all {
    age' = if (K_MAIL >= 0 and rcpt.get(1) == r and st.get(1) == "unread" and alive(r)) min(age + 1, K_MAIL + 1) else age,
    wage' = R.mapBy(q =>
      if (q != r or K_WAIT < 0) wage.get(q)
      else if (Waiting.contains(wph.get(q)) and wanted(q) != Set()) min(wage.get(q) + 1, K_WAIT + 1)
      else if (Waiting.contains(wph.get(q))) wage.get(q)
      else 0),
  }

  pure def min(a: int, b: int): int = if (a < b) a else b
  pure def max(a: int, b: int): int = if (a > b) a else b

  // the steps of recipient r: those on its messages, and its own
  action msgSteps(r: str): bool = {
    nondet m = M.filter(m => rcpt.get(m) == r).oneOf()
    any { Post(m), DeliverPost(m), Withdraw(m) }
  }

  action system(r: str): bool = any {
    msgSteps(r), Redeliver(r),
    WaitStart(r), WaitTake(r), WaitSee(r), WaitTimeout(r), WaitReread(r), WaitPrint(r), WaitMark(r), WaitDie(r),
    LandStart(r), LandAct(r), LandDone(r), LandPoll(r), LandTake(r), LandEnd(r),
    Inbox(r), AgentStop(r), AgentStopAgain(r), AgentTurn(r), HostPass(r), AgentDie(r),
    Quiet,
  }

  // one step of recipient r that takes action a (the tests use it to pick the action)
  action by(r: str, a: bool): bool = all { a, tick(r), rcpt' = rcpt, rep' = rep, surf' = surf }

  action step = {
    nondet r = R.oneOf()
    all { system(r), tick(r), rcpt' = rcpt, rep' = rep, surf' = surf }
  }

  // ---- properties (stage 20a, 5.2: 1 to 6; 6a is the double delivery of stage 20b5) ----
  // 1. a message read (or done) was shown to its recipient (a report a land acted on, too)
  val ReadIsDelivered = M.forall(m => st.get(m) == "read" implies inCtx.get(m))
  // 2. no hc send while the recipient's wait is waiting for messages
  val NoSendWhileWaiting = not(sendInWait)
  // 3. a message recorded as sent and still unread has someone who will make its recipient read it
  val SentMeansSomeoneWillRead = M.forall(m =>
    (st.get(m) == "unread" and sent.get(m) and alive(rcpt.get(m))) implies
      (agent.get(rcpt.get(m)) == "working" or wph.get(rcpt.get(m)) != "none" or hostq.get(rcpt.get(m))))
  // 4. a withdrawn message is not pushed to anyone
  val WithdrawnIsInert = not(pushedWithdrawn)
  // 5. an unread message to a live recipient is read within K_MAIL steps of the recipient (and the run does not stop
  // before)
  val UnreadReadWithinK = K_MAIL < 0 or (age <= K_MAIL and not(st.get(1) == "unread" and alive(rcpt.get(1)) and Stuck))
  // 6. a waiting wait returns within K_WAIT steps once a message is unread (and the run does not stop before); a land
  // too, once a message it does not pass is unread, in its long steps as well
  val WaitReturnsOnMail = K_WAIT < 0 or (R.forall(r => wage.get(r) <= K_WAIT
    and not(Waiting.contains(wph.get(r)) and wanted(r) != Set() and Stuck)))
  // 6a. delivery pushes a message to its recipient at most once, and once more after each hand back
  val DeliveredOnce = M.forall(m => pushes.get(m) <= 1 + backs.get(m))

  val Safety = ReadIsDelivered and NoSendWhileWaiting and SentMeansSomeoneWillRead and WithdrawnIsInert and DeliveredOnce
  val Bounded = UnreadReadWithinK and WaitReturnsOnMail

  // ---- the inductive invariant: the safety properties and the facts that keep them closed under step ----
  val TypeOK = all {
    st.in(setOfMaps(M, States)),
    rcpt.in(setOfMaps(M, R)),
    rep.in(setOfMaps(M, Set(false, true))),
    sent.in(setOfMaps(M, Set(false, true))),
    pend.in(setOfMaps(M, Set(false, true))),
    pushes.in(setOfMaps(M, 0.to(MISS + 2))),
    backs.in(setOfMaps(M, 0.to(MISS))),
    inCtx.in(setOfMaps(M, Set(false, true))),
    agent.in(setOfMaps(R, Agents)),
    surf.in(setOfMaps(R, Set("term", "sdk"))),
    hostq.in(setOfMaps(R, Set(false, true))),
    wph.in(setOfMaps(R, Phases)),
    wset.in(setOfMaps(R, M.powerset())),
    wlock.in(setOfMaps(R, Set(false, true))),
    lsync.in(setOfMaps(R, Set(false, true))),
    deaths.in(0.to(DEATHS)),
    turns.in(0.to(MISS)),
    waits.in(0.to(WAITS)),
    sendInWait.in(Set(false, true)),
    pushedWithdrawn.in(Set(false, true)),
    age.in(0.to(max(K_MAIL + 1, 0))),
    wage.in(setOfMaps(R, 0.to(max(K_WAIT + 1, 0)))),
  }

  val Lemmas = all {
    // the reread after the lock went is only in the broken variant
    not(UNLOCK_BEFORE_REREAD) implies R.forall(r => wph.get(r) != "reread"),
    // the wait lock is held exactly while the wait (or the land) waits
    R.forall(r => wlock.get(r) iff Waiting.contains(wph.get(r))),
    // only a lead runs a land, and only a land runs a long step
    R.forall(r => wph.get(r) == "land" implies (LAND and r == "lead")),
    R.forall(r => lsync.get(r) implies wph.get(r) == "land"),
    // the reports a land acted on are its recipient's, posted, and unread or read only with LAND_MARKS_EARLY
    R.forall(r => wph.get(r) == "land" implies wset.get(r).forall(m => rcpt.get(m) == r and rep.get(m) and st.get(m) != "none")),
    not(SLOW_WAIT) implies R.forall(r => wph.get(r) != "seen"),
    // a gone recipient has no wait and no host queue
    R.forall(r => not(alive(r)) implies (wph.get(r) == "none" and not(hostq.get(r)))),
    // what a wait holds is its recipient's and was posted (it was recorded as sent when taken, but a Stop that lets the
    // turn end may hand it back before the wait prints it)
    R.forall(r => wset.get(r).forall(m => rcpt.get(m) == r)),
    R.forall(r => wph.get(r) == "got" implies wset.get(r).forall(m => st.get(m) != "none")),
    R.forall(r => Set("none", "loop", "seen").contains(wph.get(r)) implies wset.get(r) == Set()),
    // only a lead's wait prints bodies
    R.forall(r => wph.get(r) == "shown" implies r == "lead"),
    // what a lead's wait printed is in the context
    R.forall(r => wph.get(r) == "shown" implies wset.get(r).forall(m => inCtx.get(m))),
    // a pushed message was recorded as sent
    M.forall(m => pushes.get(m) > backs.get(m) implies sent.get(m)),
    M.forall(m => backs.get(m) <= turns),
    // a message not posted yet is untouched
    M.forall(m => st.get(m) == "none" implies (not(sent.get(m)) and pushes.get(m) == 0 and backs.get(m) == 0 and not(inCtx.get(m)) and not(pend.get(m)))),
    // an idle agent with an unread message that was sent has its host's queue or a wait that has it
    M.forall(m => (st.get(m) == "unread" and sent.get(m) and agent.get(rcpt.get(m)) == "idle") implies
      (hostq.get(rcpt.get(m)) or Set("loop", "seen", "land", "got").contains(wph.get(rcpt.get(m))))),
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// The bounds start from stage 20a, 5.3: two recipients, three messages, one death, two turns an agent starts by
// itself, two waits. The clocks count the steps of one recipient, so the bounded properties are checked with one
// recipient at a time, one clock at a time (MailLeadRead, MailLeadWait, MailWorkerRead, MailWorkerWait); K = -1
// turns a clock off.

// the safety properties with both recipients (the inductive invariant Ind)
module MailBase {
  import Mail(R = Set("lead", "worker"), M = 1.to(3), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*

  pure val toLead = Map(1 -> "lead", 2 -> "lead", 3 -> "worker")
  pure val terms = Map("lead" -> "term", "worker" -> "term")

  // a message posted while a lead waits is left to the wait (no hc send), and the wait prints it before it marks it
  run waitTakesWhatDeliveryLeftTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", AgentStop("lead")))
      .then(by("lead", Post(1)))
      .then(by("lead", DeliverPost(1)))
      .expect(pushes.get(1) == 0 and not(sent.get(1)) and st.get(1) == "unread")
      .then(by("lead", WaitTake("lead")))
      .expect(sent.get(1) and not(wlock.get("lead")))
      .then(by("lead", WaitPrint("lead")))
      .expect(inCtx.get(1) and st.get(1) == "unread" and agent.get("lead") == "working")
      .then(by("lead", WaitMark("lead")))
      .expect(st.get(1) == "read" and Safety)

  // a wait at its limit reads once more: a message that came after its last poll is returned, not left
  run waitAtLimitReadsOnceMoreTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", Post(2)))
      .then(by("lead", DeliverPost(2)))
      .then(by("lead", WaitTimeout("lead")))
      .expect(wph.get("lead") == "got" and wset.get("lead") == Set(2) and sent.get(2))

  // an idle recipient with no wait gets an hc send, and its Stop blocks until it read the message
  run idleRecipientIsSentTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .expect(pushes.get(3) == 1 and agent.get("worker") == "working")
      .then(by("worker", Inbox("worker")))
      .then(by("worker", AgentStop("worker")))
      .expect(st.get(3) == "read" and inCtx.get(3) and agent.get("worker") == "idle")

  // a land acts on a report and leaves it unread; a request in its long step returns it, and it prints both before it
  // marks them
  run landReturnsInItsLongStepTest =
    initLand(toLead, Map(1 -> true, 2 -> false, 3 -> false), terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", LandStart("lead")))
      .then(by("lead", Post(1)))
      .then(by("lead", DeliverPost(1)))
      .then(by("lead", LandAct("lead")))
      .expect(lsync.get("lead") and st.get(1) == "unread" and pushes.get(1) == 0)
      .then(by("lead", Post(2)))
      .then(by("lead", DeliverPost(2)))
      .then(by("lead", LandTake("lead")))
      .expect(wset.get("lead") == Set(1, 2) and not(wlock.get("lead")) and not(lsync.get("lead")))
      .then(by("lead", WaitPrint("lead")))
      .then(by("lead", WaitMark("lead")))
      .expect(st.get(1) == "read" and st.get(2) == "read" and inCtx.get(1) and inCtx.get(2) and Safety)

  // a turn that ends past the Stop block without reading hands the message back, and the next redelivery sends it again
  run handBackAfterUnreadTurnTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .then(by("worker", AgentStopAgain("worker")))
      .expect(not(sent.get(3)) and backs.get(3) == 1 and agent.get("worker") == "idle" and Safety)
      .then(by("worker", Redeliver("worker")))
      .expect(sent.get(3) and pushes.get(3) == 2 and agent.get("worker") == "working" and Safety)
}

// every state with one recipient and one clock: the bounded properties
module MailLeadRead {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 29, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailLeadWait {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 14,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailWorkerRead {
  import Mail(R = Set("worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 28, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailWorkerWait {
  import Mail(R = Set("worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 14,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

// a lead that runs bnt land: its wait returns on a message that is not a report, in the long steps too
module MailLandWait {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 14,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

// broken variants: each must break its property
module MailReadBeforePrint {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = true,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailUnlockBeforeReread {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = true,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailBgWaitDies {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = true,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailDeliverNoReread {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = true,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailKeptDeferred {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = true,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailNoHandBack {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = true,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailLateSend {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 29, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = true,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

module MailSlowWait {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 14,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = true,
    LATE_SEND = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false).*
}

// (smaller bounds than the others: the search reaches the break sooner, and one land call is enough to show it)
module MailLandBlocksOnSync {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 0, MISS = 1, WAITS = 1, K_MAIL = -1, K_WAIT = 14,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = true, LAND_MARKS_EARLY = false).*
}

module MailLandMarksEarly {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = true).*
}
