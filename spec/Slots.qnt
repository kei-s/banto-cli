// -*- mode: Bluespec; -*-
// Slots: the VERIFY slots, their queue, the steps, the load gate and pause.
//
// A slot is the flock of locks/verify-slot-<n>; every taker goes through slotq::take, which holds the queue lock,
// moves the queue on (slotq::advance: dead waiters and expired seats go, the free slots are handed to the head) and
// takes a slot only when the queue admits the name (slotq::admits: a reservation, a slot set aside for a live bnt slot
// waiter, or a slot left after everyone in the queue got one). A step (steps.state) is taken by steps::take, which
// first marks a running row whose owner died as lost (steps::recover). Pause refuses only bnt start. This module is
// the code after stage 20c1 (501b1f1).
//
// Actions and the Rust functions they stand for (docs/decisions/20261127-stage-20c2-quint.md):
//
// | action | Rust |
// |---|---|
// | Join(x) | slotq::Seat::join (bnt slot -> slot::wait_turn; bnt wait --verify -> wait.rs): advance, then a kept seat is reused, a reservation looked at, or a new number taken |
// | Take(x) | slotq::take (Seat::take in the loop of bnt slot; the verify child, verify.rs): advance, admits, slot::try_take, the queue file removed |
// | Reserved(x) | slotq::Seat::reserved in bnt wait --verify: advance; with a reservation the wait returns (the seat stays reserved) |
// | LandRun(x) | bnt land (src/cli/land.rs) in the queue with a reservation: it runs verify itself at once (cmd_verify's step, the child), and the child takes the slot through the reservation; the land does not hand it back |
// | WaitLimit(x) | the wait of bnt slot or wait --verify at its limit: Seat's Drop keeps the seat (keep_until) unless it is reserved |
// | VerifyStart(x) | workercmd.rs cmd_verify: steps::take (recover, Claim or Retake), verify::refuse_if_busy (slotq::may_take; refused: Move::Release), spawn and steps::set_owner of the child |
// | ChildBusy(x) | verify.rs the child: slotq::take gave none, step_done with later (Move::Release) |
// | WorkerStart(x) | workercmd.rs, bnt worker in steps::guarded: steps::take, the load gate (loadgate::judge; refused: Move::Release); a refused step runs again only from the lead's wait, when the gate opens (wait.rs gate_opened) |
// | GateWait(x) | the lead's bnt wait in the background after a refused worker step (workercmd.rs, the GateWatch of the wait) |
// | Finish(x) | the command ends: the slot's flock goes (Held dropped), step_done or steps::end (Move::End) |
// | Die(x) | the process ends: a waiter's flock goes (no seat kept), a slot's flock goes, a running step keeps its dead owner (with CHILD_OUTLIVES, the command of the slot runs on) |
// | Expire(x) | time: a reservation (RESERVE_MS) or a kept seat (KEEP_MS) runs out (advance removes it); not while a land's child takes it (the land runs verify at once, well within RESERVE_MS) |
// | Abandon(x) | the agent does not run its command again (the lead ignores the wait's return, a worker gives up) |
// | LoadUp, LoadDown | the load average crosses the threshold of loadgate::load_max (only when one is set; with none there is no load gate and load stays false, as with LOADS = 0) |
// | Pause, Resume | pause::cmd_pause, cmd_resume |
// | Start | cli/start.rs: pause::refuse_start |
//
// What the model leaves out (also in the decision record):
// - The turn token of the load gate (loadgate::take_turn): it orders the retries of refused workers after the gate
//   opens, and its 90 seconds pass the turn on; here every refused worker may start once the load falls.
// - The verify run itself (verify-start, verify-done, the reuse of a pass): the slot and the step are what other
//   parties wait on.
// - The numbers of the queue files are kept as their order (ahead): only their order is read.
module Slots {
  // the parties: a lead's verify ("verify"), a bnt slot ("slot"), a worker step ("worker"), a lead's bnt land that runs
  // its verify ("land"); the kind of each is chosen at init from KINDS
  const P: Set[int]
  const KINDS: Set[str]
  // the slots (verify_slots; 0, no limit, uses no slot and no queue)
  const N: int
  // deaths, the agent's own choices (WaitLimit, Abandon, a reservation left unused), load and pause changes, starts.
  // LOADS = 0 is also the default with no load gate threshold set (the load never closes the gate); every run of it is
  // a run of LOADS = 1 where the load does not rise
  const DEATHS: int
  const MISS: int
  const LOADS: int
  const PAUSES: int
  const STARTS: int
  // the bound of NoStuckStep (steps of the party); -1 turns the clock off
  const K_STEP: int

  // Broken variants
  // the slots in use are not counted: the queue hands a slot that is held, and the taker does not check its flock
  const NO_FLOCK: bool
  // the verify child takes a free slot without asking the queue
  const NO_QUEUE_CHECK: bool
  // a reservation does not run out
  const NO_EXPIRY: bool
  // steps::take does not recover a running row whose owner died (the fault stage 20b0 fixed)
  const DEAD_STEP: bool
  // bnt start does not look at pause
  const PAUSE_IGNORED: bool
  // pause refuses a worker step too
  const PAUSE_BLOCKS_WORKER: bool
  // the lead's wait does not return when the gate opens for a refused worker step, so the step is not run again
  // (the wake of wait.rs gate_opened left out)
  const NO_GATE_WAKE: bool
  // a land hands its reservation back and takes a slot again without it (a wait that returns, then bnt verify)
  const LAND_HANDS_BACK: bool

  // The code before a fix (a broken variant now)
  // the holder of a slot is killed (SIGKILL, which it cannot catch) and its command runs on in its own session, while
  // the slot's flock goes with the holder (the fix: slot.rs try_take passes the slot's fd to the command,
  // sys::pass_to_children, so the flock stays until the command ends too)
  const CHILD_OUTLIVES: bool

  var kind: int -> str
  // the party has its command to run
  var want: int -> bool
  // its process: "idle", "queue" (in the loop of bnt slot or wait --verify), "child" (the verify child, before it
  // takes a slot), "gate" (a refused worker step: the lead's wait watches the gate), "run" (running its command), "done"
  var proc: int -> str
  // its queue file: "none", "wait" (not reserved), "res" (reserved); the waiter holds its flock; a kept seat; the files
  // ahead of it (the order of their numbers, slotq's next_ticket)
  var q: int -> str
  var alive: int -> bool
  var keep: int -> bool
  var aheadOf: int -> Set[int]
  // it holds a slot
  var slot: int -> bool
  // its step row: "none", "todo", "running", "done", "failed", "lost"; the owner pid of a running row is alive
  var row: int -> str
  var owner: int -> bool
  // a verify tried once without the queue; a worker refused by the load gate
  var tried: int -> bool
  var gated: int -> bool
  // a land got its reservation and runs its verify with it: from LandRun until its child takes the slot or ends
  var held: int -> bool
  // its command runs on after the holder of its slot died, without the slot (only with CHILD_OUTLIVES)
  var orphan: int -> bool
  var load: bool
  var paused: bool
  var deaths: int
  var misses: int
  var loads: int
  var pauses: int
  var starts: int
  // history: a slot taken out of the queue's order; a start while paused
  var badOrder: bool
  var badStart: bool
  // steps the party has wanted to run its command without running it
  var age: int -> int

  // S has fewer than k parties (written without the size of a set, which the symbolic check handles slowly; k is
  // at most 3 here: N is 1 or 2)
  pure def fewer(S: Set[int], k: int): bool =
    if (k <= 0) false
    else if (k == 1) S == Set()
    else if (k == 2) S.forall(a => S.forall(b => a == b))
    else if (k == 3) S.forall(a => S.forall(b => S.forall(c => a == b or b == c or a == c)))
    else S.size() < k
  // an entry that advance keeps: reserved, or a live waiter, or a kept seat
  def kept(x: int): bool = q.get(x) == "res" or (q.get(x) == "wait" and (alive.get(x) or keep.get(x)))
  def unres(x: int): bool = q.get(x) == "wait" and (alive.get(x) or keep.get(x))
  // the slots in use (the flock peek, slot::busy; a holder has left the queue) and the reservations in the queue:
  // slotq::advance's free slots are N less these
  def taken: Set[int] = P.filter(x => (slot.get(x) and not(NO_FLOCK)) or q.get(x) == "res")
  // it hands the free slots to the first unreserved entries, one each, in the order of the queue: x gets one when the
  // unreserved entries ahead of it and the taken slots are fewer than N
  def handed(x: int): bool = unres(x) and fewer(taken.union(aheadOf.get(x).filter(y => unres(y))), N)
  // a live bnt slot waiter gets its slot set aside; any other entry handed one gets a reservation
  def earmarked(x: int): bool = handed(x) and kind.get(x) == "slot" and alive.get(x)
  // a slot is left after everyone in the queue got one (free_left > 0: each of the first entries gets one, so the
  // unreserved entries and the taken slots are fewer than N)
  def slotLeft: bool = fewer(taken.union(P.filter(y => unres(y))), N)
  // the queue after advance
  def qAdv(x: int): str =
    if (not(kept(x))) "none"
    else if (handed(x) and not(earmarked(x))) "res"
    else q.get(x)
  // slotq::admits after advance
  def admits(x: int): bool = qAdv(x) == "res" or earmarked(x) or (qAdv(x) == "none" and slotLeft)

  // what the property reads (written apart from admits): the taker has a reservation, or the slots in use, the other
  // reservations and the unreserved entries ahead of it (all of them, when it is not in the queue) are fewer than N
  def inOrder(x: int): bool = qAdv(x) == "res" or
    fewer(P.filter(y => y != x and (slot.get(y) or q.get(y) == "res"
      or (unres(y) and (not(kept(x)) or aheadOf.get(x).contains(y))))), N)

  // the queue admits x and a slot is free (slot::try_take on the flocks)
  def canTake(x: int): bool = ((proc.get(x) == "queue" and kind.get(x) == "slot") or proc.get(x) == "child")
    and (admits(x) or (NO_QUEUE_CHECK and proc.get(x) == "child")) and (fewer(P.filter(y => slot.get(y)), N) or NO_FLOCK)

  // the queue files after advance, with the file of x set apart (the caller writes it; a file x makes now, fresh, goes
  // to the end)
  def staysAfter(x: int, qx: str, y: int): bool = if (y == x) qx != "none" else qAdv(y) != "none"
  action advance(x: int, qx: str, ax: bool, kx: bool, fresh: bool): bool = all {
    q' = P.mapBy(y => if (y == x) qx else qAdv(y)),
    alive' = P.mapBy(y => if (y == x) ax else alive.get(y)),
    keep' = P.mapBy(y => if (y == x) kx else if (qAdv(y) == "res") false else keep.get(y) and kept(y)),
    aheadOf' = P.mapBy(y =>
      if (not(staysAfter(x, qx, y))) Set()
      else if (y == x and fresh) P.filter(z => z != x and staysAfter(x, qx, z))
      else aheadOf.get(y).filter(z => staysAfter(x, qx, z) and not(z == x and fresh))),
  }

  action keepQueue = all { q' = q, alive' = alive, keep' = keep, aheadOf' = aheadOf }
  action keepEnv = all {
    load' = load, paused' = paused, loads' = loads, pauses' = pauses, starts' = starts, badStart' = badStart, orphan' = orphan,
  }
  // the actions that do not touch held: those of the other parties, of the queue, and of x before or after its land run
  action keepHeld = all { held' = held }
  action keepCounts = all { deaths' = deaths, misses' = misses }

  // steps::take: a running row with a dead owner is lost first (recover), then Claim or Retake makes it running with
  // this owner; a running row with a live owner is Busy (None)
  def takeStep(s: str, o: bool): str =
    if (s == "running" and (o or DEAD_STEP)) "busy"
    else "running"

  action Join(x: int): bool = all {
    want.get(x),
    proc.get(x) == "idle",
    kind.get(x) == "slot" or kind.get(x) == "verify" or kind.get(x) == "land",
    not(slot.get(x)),
    // a verify tries without the queue first (VerifyStart), then joins as the refusal says; with a reservation its
    // wait returns at once, so it runs verify instead (VerifyStart); a land joins the queue first
    kind.get(x) == "slot" or kind.get(x) == "land" or (tried.get(x) and qAdv(x) != "res"),
    val qa = qAdv(x)
    // reserved: look at the reservation without a lock; kept: reuse the seat; else a new file at the end
    if (qa == "res") advance(x, "res", false, false, false)
    else if (qa == "wait") advance(x, "wait", true, false, false)
    else advance(x, "wait", true, false, true),
    proc' = proc.set(x, "queue"),
    want' = want, kind' = kind, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    deaths' = deaths, misses' = misses, badOrder' = badOrder, keepEnv, keepHeld,
  }

  // take a slot (bnt slot's loop, or the verify child)
  action Take(x: int): bool = all {
    canTake(x),
    badOrder' = (badOrder or not(inOrder(x))),
    slot' = slot.set(x, true),
    proc' = proc.set(x, "run"),
    // taken through a reservation or a set-aside slot, it leaves the queue
    advance(x, "none", false, false, false),
    want' = want, kind' = kind, row' = row, owner' = owner, tried' = tried, gated' = gated,
    held' = held.set(x, false),
    keepCounts, keepEnv,
  }

  // bnt wait --verify: with a reservation it returns (the seat stays reserved)
  action Reserved(x: int): bool = all {
    proc.get(x) == "queue",
    kind.get(x) == "verify",
    qAdv(x) == "res",
    advance(x, "res", false, false, false),
    proc' = proc.set(x, "idle"),
    want' = want, kind' = kind, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    badOrder' = badOrder, keepCounts, keepEnv, keepHeld,
  }

  // bnt land in the queue: with a reservation it runs verify itself at once; the child takes the slot through the
  // reservation (LAND_HANDS_BACK: the reservation goes back, and the child takes a slot as the queue admits it)
  action LandRun(x: int): bool = all {
    proc.get(x) == "queue",
    kind.get(x) == "land",
    qAdv(x) == "res",
    takeStep(row.get(x), owner.get(x)) == "running",
    row' = row.set(x, "running"), owner' = owner.set(x, true), proc' = proc.set(x, "child"),
    held' = held.set(x, true),
    advance(x, if (LAND_HANDS_BACK) "none" else "res", false, false, false),
    want' = want, kind' = kind, slot' = slot, tried' = tried, gated' = gated,
    badOrder' = badOrder, keepCounts, keepEnv,
  }

  action WaitLimit(x: int): bool = all {
    proc.get(x) == "queue" or proc.get(x) == "gate",
    misses < MISS,
    misses' = misses + 1,
    proc' = proc.set(x, "idle"),
    // Drop: a seat that is not reserved is kept
    if (q.get(x) == "wait") all { q' = q, alive' = alive.set(x, false), keep' = keep.set(x, true), aheadOf' = aheadOf }
    else all { q' = q, alive' = alive.set(x, false), keep' = keep, aheadOf' = aheadOf },
    want' = want, kind' = kind, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    deaths' = deaths, badOrder' = badOrder, keepEnv, keepHeld,
  }

  // bnt verify: the step, then the queue's answer (may_take); without a slot the step goes back to todo
  action VerifyStart(x: int): bool = all {
    want.get(x),
    proc.get(x) == "idle",
    kind.get(x) == "verify",
    // the first try, or with a reservation (after the wait returned)
    not(tried.get(x)) or qAdv(x) == "res",
    takeStep(row.get(x), owner.get(x)) == "running",
    if (admits(x)) all {
      row' = row.set(x, "running"), owner' = owner.set(x, true), proc' = proc.set(x, "child"),
    } else all {
      row' = row.set(x, "todo"), owner' = owner.set(x, false), proc' = proc,
    },
    tried' = tried.set(x, true),
    advance(x, qAdv(x), alive.get(x), keep.get(x) and qAdv(x) != "res", false),
    want' = want, kind' = kind, slot' = slot, gated' = gated,
    badOrder' = badOrder, keepCounts, keepEnv, keepHeld,
  }

  // the verify child found no slot: the step goes back to todo, and the lead waits in the queue again
  action ChildBusy(x: int): bool = all {
    proc.get(x) == "child",
    not(canTake(x)),
    row' = row.set(x, "todo"),
    owner' = owner.set(x, false),
    proc' = proc.set(x, "idle"),
    advance(x, qAdv(x), alive.get(x), keep.get(x) and qAdv(x) != "res", false),
    want' = want, kind' = kind, slot' = slot, tried' = tried, gated' = gated,
    held' = held.set(x, false),
    badOrder' = badOrder, keepCounts, keepEnv,
  }

  // bnt worker: the step, then the load gate (refused: the step goes back to todo until the load falls). The first
  // try is the lead's; a refused step runs again from the lead's wait, when the gate opens
  def workerTurn(x: int): bool = (proc.get(x) == "idle" and not(gated.get(x)))
    or (proc.get(x) == "gate" and not(load) and not(NO_GATE_WAKE))
  action WorkerStart(x: int): bool = all {
    want.get(x),
    kind.get(x) == "worker",
    workerTurn(x),
    not(PAUSE_BLOCKS_WORKER and paused),
    takeStep(row.get(x), owner.get(x)) == "running",
    if (load) all {
      row' = row.set(x, "todo"), owner' = owner.set(x, false), proc' = proc.set(x, "idle"), gated' = gated.set(x, true),
    } else all {
      row' = row.set(x, "running"), owner' = owner.set(x, true), proc' = proc.set(x, "run"), gated' = gated.set(x, false),
    },
    want' = want, kind' = kind, slot' = slot, tried' = tried,
    badOrder' = badOrder, keepQueue, keepCounts, keepEnv, keepHeld,
  }

  // the lead runs bnt wait in the background for its refused worker step
  action GateWait(x: int): bool = all {
    want.get(x),
    proc.get(x) == "idle",
    kind.get(x) == "worker",
    gated.get(x),
    proc' = proc.set(x, "gate"),
    want' = want, kind' = kind, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    badOrder' = badOrder, keepQueue, keepCounts, keepEnv, keepHeld,
  }

  action Finish(x: int): bool = {
    nondet ok = Set(false, true).oneOf()
    all {
      proc.get(x) == "run",
      slot' = slot.set(x, false),
      proc' = proc.set(x, "done"),
      want' = want.set(x, false),
      row' = if (row.get(x) == "running") row.set(x, if (ok) "done" else "failed") else row,
      owner' = owner.set(x, false),
      kind' = kind, tried' = tried, gated' = gated,
      badOrder' = badOrder, keepQueue, keepCounts, keepEnv, keepHeld,
    }
  }

  action Die(x: int): bool = all {
    deaths < DEATHS,
    Set("queue", "child", "gate", "run").contains(proc.get(x)),
    deaths' = deaths + 1,
    proc' = proc.set(x, "idle"),
    slot' = slot.set(x, false),
    orphan' = if (CHILD_OUTLIVES and slot.get(x)) orphan.set(x, true) else orphan,
    // a running step keeps its dead owner; a waiter keeps no seat
    owner' = owner.set(x, false),
    if (proc.get(x) == "queue") all { q' = q, alive' = alive.set(x, false), keep' = keep.set(x, false), aheadOf' = aheadOf }
    else keepQueue,
    want' = want, kind' = kind, row' = row, tried' = tried, gated' = gated,
    held' = held.set(x, false),
    misses' = misses, badOrder' = badOrder,
    load' = load, paused' = paused, loads' = loads, pauses' = pauses, starts' = starts, badStart' = badStart,
  }

  action Expire(x: int): bool = all {
    // a reservation runs out after its waiter returned (the wait looks every second, RESERVE_MS is 120 s)
    // (unused by a party that still wants it: the agent was slower than RESERVE_MS, one of its misses)
    (q.get(x) == "res" and proc.get(x) != "queue" and not(held.get(x)) and not(NO_EXPIRY) and (not(want.get(x)) or misses < MISS))
      or (keep.get(x) and q.get(x) == "wait"),
    if (q.get(x) == "res") all {
      q' = q.set(x, "none"), aheadOf' = P.mapBy(y => if (y == x) Set() else aheadOf.get(y).exclude(Set(x))), keep' = keep, alive' = alive,
      misses' = if (want.get(x)) misses + 1 else misses,
    } else all { keep' = keep.set(x, false), q' = q, aheadOf' = aheadOf, alive' = alive, misses' = misses },
    want' = want, kind' = kind, proc' = proc, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    badOrder' = badOrder, deaths' = deaths, keepEnv, keepHeld,
  }

  action Abandon(x: int): bool = all {
    want.get(x),
    proc.get(x) == "idle",
    misses < MISS,
    misses' = misses + 1,
    want' = want.set(x, false),
    kind' = kind, proc' = proc, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    deaths' = deaths, badOrder' = badOrder, keepQueue, keepEnv, keepHeld,
  }

  action keepParties = all {
    kind' = kind, want' = want, proc' = proc, slot' = slot, row' = row, owner' = owner, tried' = tried,
    gated' = gated, badOrder' = badOrder, keepQueue, keepCounts, keepHeld,
  }

  action LoadUp = all {
    not(load), loads < LOADS,
    load' = true, loads' = loads + 1,
    paused' = paused, pauses' = pauses, starts' = starts, badStart' = badStart, orphan' = orphan, keepParties,
  }

  action LoadDown = all {
    load,
    load' = false,
    loads' = loads, paused' = paused, pauses' = pauses, starts' = starts, badStart' = badStart, orphan' = orphan, keepParties,
  }

  action Pause = all {
    not(paused), pauses < PAUSES,
    paused' = true, pauses' = pauses + 1,
    load' = load, loads' = loads, starts' = starts, badStart' = badStart, orphan' = orphan, keepParties,
  }

  action Resume = all {
    paused,
    paused' = false,
    load' = load, loads' = loads, pauses' = pauses, starts' = starts, badStart' = badStart, orphan' = orphan, keepParties,
  }

  action Start = all {
    starts < STARTS,
    not(paused) or PAUSE_IGNORED,
    starts' = starts + 1,
    badStart' = (badStart or paused),
    load' = load, loads' = loads, paused' = paused, pauses' = pauses, orphan' = orphan, keepParties,
  }

  // every party ran its command or gave it up
  val Finished = P.forall(x => not(want.get(x)))
  action Quiet: bool = all { Finished, keepParties, keepEnv }

  // The steps the system owes, in one predicate: the steps of a party that wants to run (the agent runs its command
  // again as the output says; a waiter's loop; the verify child; the command's end), and time (a reservation or a
  // kept seat runs out, the load falls). The steps of the environment (a death, a wait at its limit, a party giving
  // up, the load rising, pause and resume, a start) may happen but are not owed. Stuck: none of them can happen, and
  // the run is not finished (the explicit search runs with deadlock checking off, so the bounded property names it)
  def canJoin(x: int): bool = want.get(x) and proc.get(x) == "idle" and not(slot.get(x))
    and (kind.get(x) == "slot" or kind.get(x) == "land" or (kind.get(x) == "verify" and tried.get(x) and qAdv(x) != "res"))
  def canVerify(x: int): bool = want.get(x) and proc.get(x) == "idle" and kind.get(x) == "verify"
    and (not(tried.get(x)) or qAdv(x) == "res") and takeStep(row.get(x), owner.get(x)) == "running"
  def canWork(x: int): bool = want.get(x) and kind.get(x) == "worker"
    and workerTurn(x) and not(PAUSE_BLOCKS_WORKER and paused) and takeStep(row.get(x), owner.get(x)) == "running"
  def canGateWait(x: int): bool = want.get(x) and proc.get(x) == "idle" and kind.get(x) == "worker" and gated.get(x)
  val CanStep = Finished or load or P.exists(x =>
    canJoin(x) or canVerify(x) or canWork(x) or canGateWait(x) or canTake(x)
    or (proc.get(x) == "queue" and kind.get(x) == "verify" and qAdv(x) == "res")
    or (proc.get(x) == "queue" and kind.get(x) == "land" and qAdv(x) == "res" and takeStep(row.get(x), owner.get(x)) == "running")
    or (proc.get(x) == "child" and not(canTake(x)))
    or proc.get(x) == "run"
    or (q.get(x) == "res" and proc.get(x) != "queue" and not(held.get(x)) and not(NO_EXPIRY) and not(want.get(x))) or (keep.get(x) and q.get(x) == "wait"))
  val Stuck = not(CanStep)

  action initWith(k: int -> str): bool = all {
    kind' = k,
    want' = P.mapBy(x => true),
    proc' = P.mapBy(x => "idle"),
    q' = P.mapBy(x => "none"),
    alive' = P.mapBy(x => false),
    keep' = P.mapBy(x => false),
    aheadOf' = P.mapBy(x => Set()),
    slot' = P.mapBy(x => false),
    row' = P.mapBy(x => "none"),
    owner' = P.mapBy(x => false),
    tried' = P.mapBy(x => false),
    gated' = P.mapBy(x => false),
    held' = P.mapBy(x => false),
    orphan' = P.mapBy(x => false),
    load' = false,
    paused' = false,
    deaths' = 0,
    misses' = 0,
    loads' = 0,
    pauses' = 0,
    starts' = 0,
    badOrder' = false,
    badStart' = false,
    age' = P.mapBy(x => 0),
  }

  action init = {
    nondet k = setOfMaps(P, KINDS).oneOf()
    initWith(k)
  }

  pure def min(a: int, b: int): int = if (a < b) a else b

  // the clock of party x, counted in its own steps: it ages while x wants to run and does not run yet
  def waiting(y: int): bool = want.get(y) and not(Set("run", "done").contains(proc.get(y)))
  action tick(x: int): bool = all {
    age' = P.mapBy(y =>
      if (not(waiting(y))) 0
      else if (y == x and K_STEP >= 0) min(age.get(y) + 1, K_STEP + 1)
      else age.get(y)),
  }

  action system(x: int): bool = any {
    Join(x), Take(x), Reserved(x), LandRun(x), WaitLimit(x), VerifyStart(x), ChildBusy(x), WorkerStart(x),
    GateWait(x), Finish(x), Die(x), Expire(x), Abandon(x),
  }

  action envStep: bool = all {
    any { LoadUp, LoadDown, Pause, Resume, Start, Quiet },
    age' = P.mapBy(y => if (waiting(y)) age.get(y) else 0),
  }

  // one step of party x that takes action a (the tests use it to pick the action)
  action by(x: int, a: bool): bool = all { a, tick(x) }

  action step = {
    nondet x = P.oneOf()
    any { all { system(x), tick(x) }, envStep }
  }

  // ---- properties (stage 20a, 5.2: 22 to 25) ----
  // 22. at most N slots are in use, and at most N commands run (a command whose slot holder died counts too)
  val AtMostNSlots = fewer(P.filter(x => slot.get(x)), N + 1)
    and P.forall(x => orphan.get(x) implies fewer(P.filter(y => slot.get(y) or (orphan.get(y) and y != x)), N))
  // 23. a slot is taken in the queue's order: by a reservation, or with fewer unreserved entries ahead than free slots
  val QueueOrder = not(badOrder)
  // 24. a party that wants to run its command runs it within K_STEP of its steps (a step whose owner died is taken
  // again, a reservation not used runs out), and the run does not stop before
  val NoStuckStep = K_STEP < 0 or P.forall(x => age.get(x) <= K_STEP
    and not(want.get(x) and not(Set("run", "done").contains(proc.get(x))) and Stuck))
  // 25. pause stops bnt start only (the steps of workers and verifies go on: NoStuckStep with PAUSE_BLOCKS_WORKER)
  val PauseBlocksOnlyStart = not(badStart)
  // 26. a land that got its reservation runs its verify with it: the reservation stays its own until its child takes
  // the slot, or the child or the land ends (it leaves the seat); it is not handed back for another party to take
  val ReservedRuns = P.forall(x => held.get(x) implies q.get(x) == "res")

  val Safety = AtMostNSlots and QueueOrder and PauseBlocksOnlyStart and ReservedRuns
  val Bounded = NoStuckStep

  val TypeOK = all {
    kind.in(setOfMaps(P, KINDS)),
    want.in(setOfMaps(P, Set(false, true))),
    proc.in(setOfMaps(P, Set("idle", "queue", "child", "gate", "run", "done"))),
    q.in(setOfMaps(P, Set("none", "wait", "res"))),
    alive.in(setOfMaps(P, Set(false, true))),
    keep.in(setOfMaps(P, Set(false, true))),
    aheadOf.in(setOfMaps(P, powerset(P))),
    slot.in(setOfMaps(P, Set(false, true))),
    row.in(setOfMaps(P, Set("none", "todo", "running", "done", "failed", "lost"))),
    owner.in(setOfMaps(P, Set(false, true))),
    tried.in(setOfMaps(P, Set(false, true))),
    gated.in(setOfMaps(P, Set(false, true))),
    held.in(setOfMaps(P, Set(false, true))),
    orphan.in(setOfMaps(P, Set(false, true))),
    load.in(Set(false, true)),
    paused.in(Set(false, true)),
    deaths.in(0.to(DEATHS)),
    misses.in(0.to(MISS)),
    loads.in(0.to(LOADS)),
    pauses.in(0.to(PAUSES)),
    starts.in(0.to(STARTS)),
    badOrder.in(Set(false, true)),
    badStart.in(Set(false, true)),
    age.in(setOfMaps(P, 0.to(if (K_STEP < 0) 0 else K_STEP + 1))),
  }

  val Lemmas = all {
    // a slot is held only while the command runs
    P.forall(x => slot.get(x) implies proc.get(x) == "run"),
    // a party in the queue loop has its file, and only a live waiter's file has its flock
    P.forall(x => proc.get(x) == "queue" implies q.get(x) != "none"),
    P.forall(x => alive.get(x) implies (proc.get(x) == "queue" and q.get(x) != "none")),
    P.forall(x => (proc.get(x) == "queue" and q.get(x) == "wait") implies alive.get(x)),
    P.forall(x => keep.get(x) implies (q.get(x) == "wait" and not(alive.get(x)))),
    // the order of the files is a strict total order of the files
    P.forall(x => aheadOf.get(x).forall(y => y != x and q.get(y) != "none")),
    P.forall(x => q.get(x) == "none" implies aheadOf.get(x) == Set()),
    P.forall(x => P.forall(y => (x != y and q.get(x) != "none" and q.get(y) != "none")
      implies (aheadOf.get(x).contains(y) != aheadOf.get(y).contains(x)))),
    P.forall(x => aheadOf.get(x).forall(y => aheadOf.get(y).forall(z => aheadOf.get(x).contains(z)))),
    // only a bnt slot waits in the queue loop to take a slot itself; only a verify or a land has a child
    P.forall(x => proc.get(x) == "queue" implies kind.get(x) != "worker"),
    P.forall(x => proc.get(x) == "child" implies Set("verify", "land").contains(kind.get(x))),
    // a land holds its reservation only while its child runs
    P.forall(x => held.get(x) implies (kind.get(x) == "land" and proc.get(x) == "child")),
    // only a refused worker step is watched by the lead's wait
    P.forall(x => proc.get(x) == "gate" implies (kind.get(x) == "worker" and gated.get(x))),
    // a command runs on without its slot only in the broken variant
    P.forall(x => orphan.get(x) implies CHILD_OUTLIVES),
    // the step: running with a live owner only while its command or child runs; a bnt slot has no step
    P.forall(x => (row.get(x) == "running" and owner.get(x)) iff (Set("child", "run").contains(proc.get(x)) and kind.get(x) != "slot")),
    P.forall(x => owner.get(x) implies row.get(x) == "running"),
    P.forall(x => kind.get(x) == "slot" implies row.get(x) == "none"),
    // done means ended and not wanted
    P.forall(x => proc.get(x) == "done" implies not(want.get(x))),
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// One slot (N = 1). The safety properties with three parties of any kinds; the bounded property with two parties,
// one clock each

// the safety properties (the inductive invariant Ind)
module SlotsBase {
  import Slots(P = 1.to(3), KINDS = Set("verify", "slot", "worker", "land"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 1, PAUSES = 1, STARTS = 1, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*

  // a bnt slot waits in the queue; a verify without the queue is refused while it waits, and its step goes back
  run verifyWaitsBehindTheQueueTest =
    initWith(Map(1 -> "slot", 2 -> "verify", 3 -> "worker"))
      .then(by(1, Join(1)))
      .then(by(2, VerifyStart(2)))
      .expect(row.get(2) == "todo" and proc.get(2) == "idle" and Safety)
      .then(by(1, Take(1)))
      .expect(slot.get(1) and Safety)

  // a verify step whose owner died is taken again: recover marks it lost, retake runs it
  run deadOwnerIsRecoveredTest =
    initWith(Map(1 -> "verify", 2 -> "slot", 3 -> "worker"))
      .then(by(1, VerifyStart(1)))
      .then(by(1, Take(1)))
      .then(by(1, Die(1)))
      .expect(row.get(1) == "running" and not(owner.get(1)))
      .then(by(1, Join(1)))
      .then(by(1, Reserved(1)))
      .then(by(1, VerifyStart(1)))
      .expect(row.get(1) == "running" and owner.get(1) and proc.get(1) == "child" and Safety)

  // a land with its reservation runs verify with it: the reservation stays its own until its child takes the slot,
  // while a bnt slot that joined later waits
  run landRunsWithItsReservationTest =
    initWith(Map(1 -> "land", 2 -> "slot", 3 -> "worker"))
      .then(by(1, Join(1)))
      .then(by(2, Join(2)))
      .then(by(1, LandRun(1)))
      .expect(proc.get(1) == "child" and q.get(1) == "res" and held.get(1) and not(canTake(2)) and Safety)
      .then(by(1, Take(1)))
      .expect(slot.get(1) and not(held.get(1)) and q.get(1) == "none" and Safety)
}

// two slots: the safety properties with three parties (the inductive invariant Ind), and every reachable state with
// three parties (a bnt slot, two verifies or a worker)
module SlotsTwoBase {
  import Slots(P = 1.to(3), KINDS = Set("verify", "slot"), N = 2, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsTwo {
  import Slots(P = 1.to(3), KINDS = Set("verify", "slot"), N = 2, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

// every reachable state with two parties: a verify and a bnt slot, a verify and a worker
module SlotsVerifySlot {
  import Slots(P = 1.to(2), KINDS = Set("verify", "slot"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 1, PAUSES = 1, STARTS = 1, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsVerifyWorker {
  import Slots(P = 1.to(2), KINDS = Set("verify", "worker"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 1, PAUSES = 1, STARTS = 1, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

// every reachable state with two parties: a land and a bnt slot
module SlotsLandSlot {
  import Slots(P = 1.to(2), KINDS = Set("land", "slot"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

// broken variants: each must break its property
module SlotsNoFlock {
  import Slots(P = 1.to(2), KINDS = Set("verify", "slot"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = true, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsNoQueueCheck {
  import Slots(P = 1.to(2), KINDS = Set("verify", "slot"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = true, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

// the same with two slots and three parties
module SlotsTwoNoQueueCheck {
  import Slots(P = 1.to(3), KINDS = Set("verify", "slot"), N = 2, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = true, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsNoExpiry {
  import Slots(P = 1.to(2), KINDS = Set("verify", "slot"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = true, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsDeadStep {
  import Slots(P = 1.to(2), KINDS = Set("verify", "worker"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = true, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsPauseIgnored {
  import Slots(P = Set(1), KINDS = Set("worker"), N = 1, DEATHS = 0, MISS = 0,
    LOADS = 0, PAUSES = 1, STARTS = 1, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = true,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

module SlotsPauseBlocksWorker {
  import Slots(P = Set(1), KINDS = Set("worker"), N = 1, DEATHS = 0, MISS = 0,
    LOADS = 0, PAUSES = 1, STARTS = 1, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = true, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

// the lead's wait does not wake for the refused worker step when the gate opens
module SlotsNoGateWake {
  import Slots(P = Set(1), KINDS = Set("worker"), N = 1, DEATHS = 0, MISS = 0,
    LOADS = 1, PAUSES = 0, STARTS = 0, K_STEP = 11,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = true, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*
}

// a land hands its reservation back before its child takes the slot
module SlotsLandHandsBack {
  import Slots(P = 1.to(2), KINDS = Set("land", "slot"), N = 1, DEATHS = 1, MISS = 1,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = true).*
}

// the holder is killed and its command runs on without the slot (the code before the fix)
module SlotsChildOutlives {
  import Slots(P = 1.to(2), KINDS = Set("slot"), N = 1, DEATHS = 1, MISS = 0,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = true,
    LAND_HANDS_BACK = false).*
}

// The traces that tests/spec_slots.rs replays against src/slotq.rs with quint-connect (`quint run --mbt`;
// docs/decisions/20261210-slots-trace-kinds.md). Not an instance of spec/expect.txt: it only takes some actions of
// Slots, under names of its own (the replay reads mbt::actionTaken, so each step must be one named action):
// three parties of the kinds slot, verify and land (picked at init), two slots; no deaths, load, pause or starts;
// MISS = 3 so that a reservation can run out.
module SlotsTrace {
  import Slots(P = 1.to(3), KINDS = Set("slot", "verify", "land"), N = 2, DEATHS = 0, MISS = 3,
    LOADS = 0, PAUSES = 0, STARTS = 0, K_STEP = -1,
    NO_FLOCK = false, NO_QUEUE_CHECK = false, NO_EXPIRY = false, DEAD_STEP = false, PAUSE_IGNORED = false,
    PAUSE_BLOCKS_WORKER = false, NO_GATE_WAKE = false, CHILD_OUTLIVES = false,
    LAND_HANDS_BACK = false).*

  // the replay reads the kinds from this pick
  action traceInit = {
    nondet kinds = setOfMaps(P, KINDS).oneOf()
    initWith(kinds)
  }
  action join(x: int): bool = all { Join(x), age' = age }
  // bnt slot's loop takes a slot, or the verify child takes one (of a verify or a land)
  action take(x: int): bool = all { Take(x), age' = age }
  // a round of the queue that changes no process: it moves the queue on (advance) and keeps x as it is (Slots leaves
  // these rounds out, as they change nothing that Slots checks)
  action round(x: int): bool = all {
    advance(x, qAdv(x), alive.get(x), keep.get(x) and qAdv(x) != "res", false),
    want' = want, kind' = kind, proc' = proc, slot' = slot, row' = row, owner' = owner, tried' = tried, gated' = gated,
    badOrder' = badOrder, age' = age, keepCounts, keepEnv, keepHeld,
  }
  // Seat::take in the loop of bnt slot when the queue does not admit x or no slot is free: it takes none
  action refused(x: int): bool = all { proc.get(x) == "queue", kind.get(x) == "slot", not(canTake(x)), round(x) }
  // Seat::reserved in the loop of bnt wait --verify or of bnt land, when x has no reservation
  action unreserved(x: int): bool = all {
    proc.get(x) == "queue", kind.get(x) == "verify" or kind.get(x) == "land", qAdv(x) != "res", round(x),
  }
  action reserved(x: int): bool = all { Reserved(x), age' = age }
  action landRun(x: int): bool = all { LandRun(x), age' = age }
  // bnt verify: the queue admits it (slotq::may_take), and its child starts
  action verifyStart(x: int): bool = all { admits(x), VerifyStart(x), age' = age }
  // bnt verify: the queue does not admit it, and the step goes back to todo
  action verifyRefused(x: int): bool = all { not(admits(x)), VerifyStart(x), age' = age }
  action childBusy(x: int): bool = all { ChildBusy(x), age' = age }
  action waitLimit(x: int): bool = all { WaitLimit(x), age' = age }
  action finish(x: int): bool = all { Finish(x), age' = age }
  action expire(x: int): bool = all { Expire(x), age' = age }
  action traceStep = {
    nondet x = P.oneOf()
    any {
      join(x), take(x), refused(x), unreserved(x), reserved(x), landRun(x), verifyStart(x), verifyRefused(x),
      childBusy(x), waitLimit(x), finish(x), expire(x),
    }
  }
}
