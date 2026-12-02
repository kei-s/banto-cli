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
// | WaitTimeout(r) | wait::wait at its limit: deliver::try_deliver_lock; held with wait::sending, return with nothing; else deliver::deliver_lock, take_unread, then drop(lock) |
// | DeliverEnd(r) | the end of a deliver_inner that pushed: the wait::SendLock and the delivery lock go |
// | WaitUnblock(r) | (WAIT_ON_SEND only) the blocking deliver::deliver_lock of a wait at its limit returns, then take_unread |
// | WaitPrint(r) | workercmd::cmd_wait: message::inbox_peek and emit_reason (src/workercmd.rs); a worker's wait prints the Got line |
// | WaitMark(r) | workercmd::cmd_wait: message::inbox_mark -> mark_read (a lead's wait only) |
// | WaitDie(r) | the wait's process ends before it prints (stdout fails, the shell is killed) |
// | Inbox(r) | bnt inbox: messageview::worker_inbox -> message::inbox_claim -> inbox_mark -> mark_read |
// | Withdraw(m) | message::withdraw -> withdraw_row -> set_withdrawn |
// | AgentStop(r) | hook::stop (src/hook.rs): blocks while unread and no wait lock, else the turn ends |
// | AgentStopAgain(r) | hook::stop in the turn after a block (stop_hook_active) with no newer unread: the turn ends with the messages unread, and deliver::hand_back makes the delivered ones undelivered again |
// | AgentTurn(r) | a turn the recipient starts by itself (a person types, a background task ends) |
// | HostPass(r) | the SDK host passes an input it kept at its idle (sdk-host/src/host.ts) |
// | AgentDie(r) | the recipient's terminal or host ends |
//
// What the model leaves out, and why (also in the decision record):
// - deliver_inner is one step, and a delivery that pushes keeps the recipient's delivery lock and its send lock
//   (wait::send_lock) until DeliverEnd, because its push (an hc send) can take long; deliveries meanwhile find the
//   delivery lock held and do nothing (Busy). The only other holder of that lock that matters here is a wait at its
//   limit (WaitTimeout), which is one step. The hc calls between its reread and its record are not split. In the code
//   the send lock is taken right after the look at the wait lock, not in the same instant: a wait at its limit that
//   comes between the two waits for the delivery lock as before this fix (safe, only slow); the model leaves that gap
//   out.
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
  // a wait at its limit waits for the delivery lock while a delivery holds it to push (the code before
  // docs/decisions/20261202-timed-out-wait-delivery-lock.md)
  const WAIT_ON_SEND: bool

  // MessageState (src/message.rs), with "none" before the post
  var st: int -> str
  // the recipient, chosen at init
  var rcpt: int -> str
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
  // the recipient's wait: "none", "loop" (waiting), "seen", "reread" and "blocked" (only in the broken variants
  // SLOW_WAIT, UNLOCK_BEFORE_REREAD and WAIT_ON_SEND), "got" (returned with
  // messages, not printed), "shown" (a lead's wait printed the bodies, not marked)
  var wph: str -> str
  var wset: str -> Set[int]
  // the wait lock (wait::WaitLock)
  var wlock: str -> bool
  // counters of the bounded environment
  var deaths: int
  var turns: int
  var waits: int
  // a delivery that pushed to the recipient still holds its delivery lock and its send lock (its push runs)
  var sending: str -> bool
  // history: an hc send while the recipient's wait was waiting; a push of a withdrawn message; a wait at its limit
  // that waited for a delivery that pushes
  var sendInWait: bool
  var pushedWithdrawn: bool
  var waitedOnSend: bool
  // steps message 1 has been unread with its recipient alive; steps a wait has waited with a message unread
  var age: int
  var wage: str -> int

  pure val States = Set("none", "unread", "read", "withdrawn")
  pure val Agents = Set("idle", "working", "gone")
  pure val Phases = Set("none", "loop", "seen", "reread", "blocked", "got", "shown")

  def unreadTo(r: str): Set[int] = M.filter(m => rcpt.get(m) == r and st.get(m) == "unread")
  def alive(r: str): bool = agent.get(r) != "gone"

  // ---- delivery: deliver_inner for recipient r and the given messages, in one step ----
  // While a delivery that pushed holds the delivery lock, another one finds it held and does nothing (Busy)
  action deliverInner(r: str, ids: Set[int]): bool = {
    // the reread: drop what was read, withdrawn or sent meanwhile
    val s = if (DELIVER_NO_REREAD) ids.filter(m => st.get(m) != "none")
            else ids.filter(m => st.get(m) == "unread" and not(sent.get(m)))
    val waiting = surf.get(r) == "term" and wlock.get(r)
    val push = not(sending.get(r)) and s != Set() and alive(r) and (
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
      sendInWait' = (sendInWait or (push and surf.get(r) == "term" and Set("loop", "seen", "reread", "blocked").contains(wph.get(r)))),
      pushedWithdrawn' = (pushedWithdrawn or (push and s.exists(m => st.get(m) == "withdrawn"))),
      sending' = if (push) sending.set(r, true) else sending,
      waitedOnSend' = waitedOnSend,
    }
  }

  action keepMsgs = all { st' = st, inCtx' = inCtx }
  action keepSend = all { sending' = sending, waitedOnSend' = waitedOnSend }
  action keepWait = all { wph' = wph, wset' = wset, wlock' = wlock, waits' = waits }
  action keepPush = all { sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, keepSend }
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
      not(sending.get(r)),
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
    // a wait that returns with nothing: its Bash call ends, so a background wait's agent gets a turn too
    agent' = if (agent.get(r) == "idle") agent.set(r, "working") else agent,
    inCtx' = inCtx,
    pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, keepSend,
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
    wset' = wset, wlock' = wlock, waits' = waits,
    keepMsgs, keepPush, keepCounts, agent' = agent, pend' = pend,
  }

  // the wait at its limit. Fixed: inside the delivery lock it reads once more, records, then lets the wait lock go.
  // When a delivery that pushes holds the delivery lock, it returns with nothing at once: that delivery saw no wait
  // lock, so it took the delivery lock before this wait began, and no delivery left a message to this wait
  action WaitTimeout(r: str): bool = all {
    (wph.get(r) == "loop" and (not(SLOW_WAIT) or unreadTo(r) == Set())) or wph.get(r) == "seen",
    if (UNLOCK_BEFORE_REREAD) all {
      wph' = wph.set(r, "reread"),
      wlock' = wlock.set(r, false),
      wset' = wset, waits' = waits,
      keepMsgs, keepPush, keepCounts, agent' = agent, pend' = pend,
    } else if (sending.get(r) and WAIT_ON_SEND) all {
      wph' = wph.set(r, "blocked"),
      waitedOnSend' = true,
      sending' = sending,
      wset' = wset, wlock' = wlock, waits' = waits,
      keepMsgs, keepCounts, agent' = agent, pend' = pend,
      sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn,
    } else if (sending.get(r)) take(r, Set())
    else take(r, unreadTo(r)),
  }

  // WAIT_ON_SEND only: the delivery lock came free, and the blocked wait reads once more inside it
  action WaitUnblock(r: str): bool = all {
    wph.get(r) == "blocked",
    not(sending.get(r)),
    take(r, unreadTo(r)),
  }

  // the delivery that pushed ends and lets its send lock and the delivery lock go
  action DeliverEnd(r: str): bool = all {
    sending.get(r),
    sending' = sending.set(r, false),
    waitedOnSend' = waitedOnSend,
    sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn,
    keepMsgs, keepWait, keepCounts, agent' = agent, pend' = pend,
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
    st' = st, wlock' = wlock, waits' = waits, keepPush, keepCounts, pend' = pend,
  }

  // inbox_mark: the shown messages that are still unread become read (or done by kind)
  action WaitMark(r: str): bool = all {
    wph.get(r) == "shown",
    st' = M.mapBy(m => if (wset.get(r).contains(m) and st.get(m) == "unread") "read" else st.get(m)),
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    inCtx' = inCtx, wlock' = wlock, waits' = waits, agent' = agent, keepPush, keepCounts, pend' = pend,
  }

  action WaitDie(r: str): bool = all {
    wph.get(r) != "none",
    agent.get(r) == "working" or (BG_WAIT_DIES and alive(r)),
    deaths < DEATHS,
    deaths' = deaths + 1,
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, false),
    waits' = waits, turns' = turns,
    keepMsgs, keepPush, agent' = agent, pend' = pend,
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
      pushes' = pushes, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, keepSend,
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
    sent' = sent, pushes' = pushes, backs' = backs, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, keepSend,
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
    waits' = waits, turns' = turns,
    sent' = sent, pushes' = pushes, backs' = backs, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, keepSend,
    keepMsgs, pend' = pend,
  }

  // nothing is left to do: every message is posted, delivered by its post, and not unread for a live recipient, and no
  // wait runs. Only here may the run stay where it is; any other state with no action is a deadlock (a stuck message)
  val Finished = M.forall(m => st.get(m) != "none" and not(pend.get(m)) and (st.get(m) != "unread" or not(alive(rcpt.get(m)))))
    and R.forall(r => (wph.get(r) == "none" and not(hostq.get(r)) or not(alive(r))) and not(sending.get(r)))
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
    or sending.get(r)
  })
  val Stuck = not(CanStep)

  // ---- init and step ----
  action initWith(t: int -> str, s: str -> str): bool = all {
    st' = M.mapBy(m => "none"),
    rcpt' = t,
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
    deaths' = 0, turns' = 0, waits' = 0,
    sendInWait' = false, pushedWithdrawn' = false,
    sending' = R.mapBy(r => false), waitedOnSend' = false,
    age' = 0,
    wage' = R.mapBy(r => 0),
  }

  action init = {
    nondet t = setOfMaps(M, R).oneOf()
    nondet s = setOfMaps(R, Set("term", "sdk")).oneOf()
    initWith(t, s)
  }

  // the clocks, counted in the steps of one recipient (steps of the other recipient run beside them and add no wait):
  // a message ages while it is unread and its recipient lives; a wait ages while it waits with a message unread, and
  // starts again from 0 when it is not waiting. They stop at K + 1, so that the state stays finite
  action tick(r: str): bool = all {
    age' = if (K_MAIL >= 0 and rcpt.get(1) == r and st.get(1) == "unread" and alive(r)) min(age + 1, K_MAIL + 1) else age,
    wage' = R.mapBy(q =>
      if (q != r or K_WAIT < 0) wage.get(q)
      else if (Set("loop", "seen").contains(wph.get(q)) and unreadTo(q) != Set()) min(wage.get(q) + 1, K_WAIT + 1)
      else if (Set("loop", "seen").contains(wph.get(q))) wage.get(q)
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
    WaitStart(r), WaitTake(r), WaitSee(r), WaitTimeout(r), WaitUnblock(r), WaitReread(r), WaitPrint(r), WaitMark(r), WaitDie(r),
    Inbox(r), AgentStop(r), AgentStopAgain(r), AgentTurn(r), HostPass(r), AgentDie(r),
    Quiet,
  }

  // one step of recipient r that takes action a (the tests use it to pick the action)
  action by(r: str, a: bool): bool = all { a, tick(r), rcpt' = rcpt, surf' = surf }

  // DeliverEnd does not count on the clocks: it ends the delivery step before it (one step before the delivery lock was
  // kept across a push), so the bounds keep their meaning
  action step = {
    nondet r = R.oneOf()
    any {
      all { system(r), tick(r), rcpt' = rcpt, surf' = surf },
      all { DeliverEnd(r), age' = age, wage' = wage, rcpt' = rcpt, surf' = surf },
    }
  }

  // ---- properties (stage 20a, 5.2: 1 to 6; 6a is the double delivery of stage 20b5) ----
  // 1. a message read (or done) was shown to its recipient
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
  // 6. a waiting wait returns within K_WAIT steps once a message is unread (and the run does not stop before)
  val WaitReturnsOnMail = K_WAIT < 0 or (R.forall(r => wage.get(r) <= K_WAIT
    and not(Set("loop", "seen").contains(wph.get(r)) and unreadTo(r) != Set() and Stuck)))
  // 6a. delivery pushes a message to its recipient at most once, and once more after each hand back
  val DeliveredOnce = M.forall(m => pushes.get(m) <= 1 + backs.get(m))
  // 7. a wait at its limit does not wait for a delivery that pushes (an hc send can take up to about 75 seconds)
  val NoWaitOnSend = not(waitedOnSend)

  val Safety = ReadIsDelivered and NoSendWhileWaiting and SentMeansSomeoneWillRead and WithdrawnIsInert and DeliveredOnce
    and NoWaitOnSend
  val Bounded = UnreadReadWithinK and WaitReturnsOnMail

  // ---- the inductive invariant: the safety properties and the facts that keep them closed under step ----
  val TypeOK = all {
    st.in(setOfMaps(M, States)),
    rcpt.in(setOfMaps(M, R)),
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
    deaths.in(0.to(DEATHS)),
    turns.in(0.to(MISS)),
    waits.in(0.to(WAITS)),
    sendInWait.in(Set(false, true)),
    pushedWithdrawn.in(Set(false, true)),
    sending.in(setOfMaps(R, Set(false, true))),
    waitedOnSend.in(Set(false, true)),
    age.in(0.to(max(K_MAIL + 1, 0))),
    wage.in(setOfMaps(R, 0.to(max(K_WAIT + 1, 0)))),
  }

  val Lemmas = all {
    // the reread after the lock went is only in the broken variant
    not(UNLOCK_BEFORE_REREAD) implies R.forall(r => wph.get(r) != "reread"),
    // the wait lock is held exactly while the wait waits
    R.forall(r => wlock.get(r) iff Set("loop", "seen", "blocked").contains(wph.get(r))),
    not(WAIT_ON_SEND) implies R.forall(r => wph.get(r) != "blocked"),
    not(SLOW_WAIT) implies R.forall(r => wph.get(r) != "seen"),
    // a gone recipient has no wait and no host queue
    R.forall(r => not(alive(r)) implies (wph.get(r) == "none" and not(hostq.get(r)))),
    // what a wait holds is its recipient's and was posted (it was recorded as sent when taken, but a Stop that lets the
    // turn end may hand it back before the wait prints it)
    R.forall(r => wset.get(r).forall(m => rcpt.get(m) == r)),
    R.forall(r => wph.get(r) == "got" implies wset.get(r).forall(m => st.get(m) != "none")),
    R.forall(r => Set("none", "loop", "seen", "blocked").contains(wph.get(r)) implies wset.get(r) == Set()),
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
      (hostq.get(rcpt.get(m)) or Set("loop", "seen", "got").contains(wph.get(rcpt.get(m))))),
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
    WAIT_ON_SEND = false).*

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

  // a wait at its limit returns with nothing at once while a delivery that began before it still pushes
  run waitAtLimitDoesNotWaitOnSendTest =
    initWith(toLead, terms)
      .then(by("lead", Post(1)))
      .then(by("lead", DeliverPost(1)))
      .expect(sending.get("lead") and pushes.get(1) == 1)
      .then(by("lead", Inbox("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", WaitTimeout("lead")))
      .expect(wph.get("lead") == "none" and not(wlock.get("lead")) and sending.get("lead") and Safety)
      .then(by("lead", DeliverEnd("lead")))
      .expect(not(sending.get("lead")) and pushes.get(1) == 1)

  // an idle recipient with no wait gets an hc send, and its Stop blocks until it read the message
  run idleRecipientIsSentTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .expect(pushes.get(3) == 1 and agent.get("worker") == "working")
      .then(by("worker", Inbox("worker")))
      .then(by("worker", AgentStop("worker")))
      .expect(st.get(3) == "read" and inCtx.get(3) and agent.get("worker") == "idle")

  // a turn that ends past the Stop block without reading hands the message back, and the next redelivery sends it again
  run handBackAfterUnreadTurnTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .then(by("worker", DeliverEnd("worker")))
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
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
    WAIT_ON_SEND = false).*
}

module MailWaitOnSend {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_ON_SEND = true).*
}
