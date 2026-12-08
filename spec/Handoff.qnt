// -*- mode: Bluespec; -*-
// Handoff: the banto handing off to a new conversation when its context is large (an Agent SDK banto replaced by bnt,
// or a terminal banto that the user clears), and another SDK banto taking over from the live one.
//
// The banto's Stop measures the context (handoff::stop) and, past the threshold, blocks once to ask for a handoff
// note. bnt banto handoff --file places it, and for an SDK banto puts the replace request and the hold
// (sdk::hold_for_handoff). At the next idle sdk::after_idle replaces the conversation (relaunch_if_requested: the old
// row closed, a new row of epoch + 1 before its claim), and the detached bnt sdk relaunch closes the old host (POST
// /close gives the inputs it did not process), puts them as the start text of the new conversation and starts the new
// host, held. At the new host's idle after its claim the start text goes first (pass_first_prompt, through the hold),
// then the hold is released and messages follow (sdk::prompt_first in every path). This module is the code after
// stage 20c1 (501b1f1), with the two fixes of stage 20c2 in sdk::cmd_relaunch: the start text of a conversation that
// is replaced before it got it goes on to the next one, and a replacement that carries nothing while messages the
// earlier conversation was woken for are unread puts a start text that tells the new conversation of them.
//
// Actions and the Rust functions they stand for (docs/decisions/20261127-stage-20c2-quint.md):
//
// | action | Rust |
// |---|---|
// | Post(m) | message::insert_message of a message to the banto that wakes it |
// | ContextGrow | the context passes [limits] banto_context_k (the usage of the transcript, handoff::context_tokens) |
// | BantoTurn(e) | the banto's turn in conversation e: bnt inbox (its unread messages read) and, when asked, bnt banto handoff --file (handoff::cmd_handoff -> place, sdk::hold_for_handoff: request_relaunch, the hold, POST /hold) |
// | TurnEnd(e) | hook.rs banto_stop -> handoff::stop: blocks once past the threshold (the mark), else the turn ends and the host reports idle (sdk state idle) |
// | Replace(e) | sdk::after_idle -> relaunch_if_requested: transition::close (Close::Handoff), the new row (start), spawn_relaunch |
// | Relaunch | sdk::cmd_relaunch: POST /close (unprocessed, or the maybe-dropped notice), the start text (meta sdk_prompt; take_left_prompt, delivered_unread), relaunch_host (started held, hold_args) or Lost::LaunchFailed |
// | Claim(e) | sdk::cmd_claim (transition::claim) of the new host |
// | PassPrompt(e) | sdk::after_idle -> pass_first_prompt: pass_text through the hold, the meta removed, release_hold |
// | ReleaseHold(e) | pass_first_prompt of a conversation without start text: release_hold |
// | Deliver(e) | deliver::redeliver -> sdk::deliver (after_idle's idle_message, the post's own delivery, the watcher): prompt_first, pass_text (relaunch_due, the state, the hold's 409, POST /input; Passed or Kept is sent) |
// | HostPass(e) | the host passes its queued inputs at its idle (sdk-host/src/host.ts prompts(); input_passed); the first turn of a new conversation gets handoff::wake's text (the note and the unread counts) |
// | UserInput(e) | the user's words to the host (POST /input of the UI; host.ts refuseIfHeld while held) |
// | HoldExpire | the hold's until passes (the host releases itself; HANDOFF_HOLD_MS) |
// | HostDie(e) | the host ends (sdk::mark_lost_hosts, or sdk state lost) |
// | Clear(e) | TERM only: the user runs /clear in the terminal banto's agent; hook.rs session_start -> handoff::wake: with the mark (handoff.pending) it removes the mark, registers the new conversation, places the kick mark (BANTO_KICK_META) and gives the note and the unread counts as the start context; without the mark, the unread counts and the kick mark when messages are unread (clear_without_note) |
// | Kick(e) | TERM only: the watcher wakes the new conversation once for the kick mark (wake::kick, wake::mark); the Stop of a turn the user started first removes the mark |
// | Swap(e) | SWAP only: sdk::cmd_banto_start --take-over: a new host on its own terminal, the registration moves to it, the old rows closed (Close::Replaced) once it started; the old agent is not stopped and no longer gets messages |
//
// The terminal path (TERM) uses the same actions for delivery: Deliver and HostPass stand for the watcher waking the
// idle banto with exit 2 for its wakers (wake::mark marks them sent). A terminal banto has no replace request, no hold
// and no start text.
//
// What the model leaves out (also in the decision record):
// - The terminal banto's Stop that asks again for /clear after the note (it only repeats the suggestion), and a
//   /clear while a turn runs (the user types it at the prompt).
// - A second /clear before the first turn of the conversation that got the note: the note was in the context of the
//   conversation that was cleared, and the next one is not given it again (the file stays on disk).
// - A take-over to or from a terminal banto (bnt banto register --take-over), and a take-over while the start text of
//   the current conversation is not passed yet.
// - A lead's conversation that bnt reopen moves to a new host (sdk::reopen_lead_host): it resumes the same
//   conversation, so nothing is handed over.
// - The contents: the note, the start text and a message are flags; the user's words are one input (0). The host
//   passes the start text first, then the messages (one input per pass).
// - Which messages are unanswered (handoff::stop does not ask while a question or final is unanswered): that only
//   delays the ask. The messages here are ones that wake the banto.
// - The other blocks of the banto's Stop (asks, approvals: Wake and Approval).
module Handoff {
  // the conversations of the banto (epochs 1 to E; epoch 1 is claimed at the start)
  const E: int
  // the messages to the banto (0 stands for the user's words, which are not messages)
  const M: Set[int]
  // the times the banto does not follow: a message it was told of and does not read, a note it was asked for and does
  // not write; only in conversations up to MISS_UNTIL (a later one follows: NewBantoReadsWithinK is about what the
  // handoff gives it)
  const MISS: int
  const MISS_UNTIL: int
  // hosts that end, POST /hold or POST /close that fail, the user's words
  const DEATHS: int
  const FAILS: int
  const USERS: int
  // the bound of NewBantoReadsWithinK (steps); -1 turns the clock off
  const K_READ: int
  // The paths (off in the first instances, which stay as they were)
  // the banto is a terminal banto: the note, /clear (Clear), the wake at SessionStart and the kick (Kick)
  const TERM: bool
  // another SDK banto takes over from the live one (Swap; an SDK banto only)
  const SWAP: bool

  // Broken variants
  // the inputs the old host did not process are not put in the new conversation's start text
  const NO_CARRY: bool
  // a delivery does not wait for the start text (no prompt_first)
  const NO_PROMPT_FIRST: bool
  // a replacement with nothing carried puts no start text (the code before this stage's fix)
  const NO_START_TEXT: bool
  // a replacement drops the start text of the conversation it replaces when that one never got it (the code before
  // this stage's fix)
  const NO_CARRY_PROMPT: bool
  // the SessionStart after a /clear gives the note and does not remove the mark (handoff::wake without its
  // remove_file), so a later /clear gives the same note again
  const WAKE_KEEPS_MARK: bool

  // a /clear without a note gives the new conversation nothing: no start context and no kick, so the messages
  // delivered to the old conversation and unread wake nobody again (the code before this stage's fix; the fix:
  // handoff::clear_without_note in src/handoff.rs wake gives the unread counts and places the kick mark)
  const CLEAR_SILENT: bool
  // a take-over puts no start text: the new host is not told of the messages delivered to the old one and unread, and
  // they wake nobody again (the code before this stage's fix; the fix: src/sdk.rs cmd_banto_start puts a start text
  // with handoff::unread_notice)
  const SWAP_SILENT: bool

  pure val Es = 1.to(E)
  pure val Inputs = M.union(Set(0))

  // the current conversation (the newest convs row of the banto's terminal)
  var cur: int
  // each conversation's row: "none", "pre" (before its claim), "idle", "working", "closed", "lost"; its host is up
  var conv: int -> str
  var hostUp: int -> bool
  // the replace request (meta banto_relaunch); bnt sdk relaunch handed off and not run yet
  var relaunch: bool
  var spawned: bool
  // the hold in the ledger (BANTO_HOLD_META), and each host's hold
  var hold: bool
  var hostHold: int -> bool
  // each conversation's start text: "none", "pending" (meta sdk_prompt), "passed"; the inputs it carries
  var prompt: int -> str
  var carried: int -> Set[int]
  // the handoff mark of the current conversation ("none", "asked", "placed"), handoff.pending, the context is large
  var memo: str
  var pending: bool
  var big: bool
  // the messages: "none", "unread", "read"; delivered (a sent row)
  var msg: int -> str
  var sent: int -> bool
  // each host's queue: the start text and the inputs queued; the inputs passed and not answered yet
  var outStart: int -> bool
  var outbox: int -> Set[int]
  var passed: int -> Set[int]
  // the messages a conversation was told of (passed inputs, the start text, handoff::wake's unread count) and the ones
  // it ignored; whether it had its first turn; whether the banto acted in the current turn
  var told: int -> Set[int]
  var ignored: int -> Set[int]
  var first: int -> bool
  var acted: bool
  var misses: int
  var deaths: int
  var fails: int
  var users: int
  // history: messages passed to a conversation before its start text; inputs not processed and not carried
  var badPrompt: bool
  var badLost: bool
  // steps a message has been unread with the banto alive after a replacement
  var age: int
  // the current conversation's first turn is told of the unread messages (the start context of handoff::wake, or the
  // start text of a take-over); the kick mark (TERM); how often the current note was given at a SessionStart (TERM)
  var tell: bool
  var kick: bool
  var notes: int

  def unread: Set[int] = M.filter(m => msg.get(m) == "unread")
  // the messages delivery gives (message::banto_wakers: unread and not sent)
  def wakers: Set[int] = M.filter(m => msg.get(m) == "unread" and not(sent.get(m)))
  def alive: bool = conv.get(cur) != "lost"
  def open(e: int): bool = Set("idle", "working").contains(conv.get(e))

  action keepMsgs = all { msg' = msg, sent' = sent }
  action keepHost = all { outStart' = outStart, outbox' = outbox, passed' = passed }
  action keepTurn = all { told' = told, ignored' = ignored, first' = first, acted' = acted }
  action keepConv = all { cur' = cur, conv' = conv, hostUp' = hostUp, relaunch' = relaunch, spawned' = spawned }
  action keepHold = all { hold' = hold, hostHold' = hostHold }
  action keepPrompt = all { prompt' = prompt, carried' = carried }
  action keepMemo = all { memo' = memo, pending' = pending, big' = big }
  action keepCounts = all { misses' = misses, deaths' = deaths, fails' = fails, users' = users }
  action keepBad = all { badPrompt' = badPrompt, badLost' = badLost }
  action keepWake = all { tell' = tell, kick' = kick, notes' = notes }

  action Post(m: int): bool = all {
    msg.get(m) == "none",
    msg' = msg.set(m, "unread"),
    sent' = sent,
    keepHost, keepTurn, keepConv, keepHold, keepPrompt, keepMemo, keepCounts, keepBad, keepWake,
  }

  // (not in the last conversation of the bounds: its replacement could not happen)
  action ContextGrow = all {
    not(big),
    cur < E,
    big' = true,
    memo' = memo, pending' = pending,
    keepMsgs, keepHost, keepTurn, keepConv, keepHold, keepPrompt, keepCounts, keepBad, keepWake,
  }

  // the banto works: it reads its unread messages (bnt inbox shows them all) and writes the note when asked. Not
  // reading a message it was told of, or not writing the note, is a miss (a message ignored once stays ignored in that
  // conversation). It answers either way, so the host's passed inputs are handled
  action BantoTurn(e: int): bool = {
    nondet reads = Set(false, true).oneOf()
    nondet writes = Set(false, true).oneOf()
    nondet holdOk = Set(false, true).oneOf()
    val skipped = if (reads) Set() else told.get(e).intersect(unread).exclude(ignored.get(e))
    val note = writes and memo == "asked"
    val missed = (if (skipped != Set()) 1 else 0) + (if (memo == "asked" and not(writes)) 1 else 0)
    // an SDK banto's note puts the replace request and the hold; a terminal banto's only the note and the mark
    val sdkNote = note and not(TERM)
    all {
      e == cur,
      conv.get(e) == "working",
      not(acted),
      missed == 0 or (misses + missed <= MISS and e <= MISS_UNTIL),
      holdOk or not(sdkNote) or fails < FAILS,
      misses' = misses + missed,
      fails' = if (sdkNote and not(holdOk)) fails + 1 else fails,
      ignored' = ignored.set(e, ignored.get(e).union(skipped)),
      msg' = if (reads) M.mapBy(m => if (msg.get(m) == "unread") "read" else msg.get(m)) else msg,
      sent' = sent,
      memo' = if (note) "placed" else memo,
      pending' = (pending or note),
      relaunch' = (relaunch or sdkNote),
      hold' = (hold or sdkNote),
      hostHold' = if (sdkNote and holdOk) hostHold.set(e, true) else hostHold,
      passed' = passed.set(e, Set()),
      acted' = true,
      outStart' = outStart, outbox' = outbox, told' = told, first' = first,
      cur' = cur, conv' = conv, hostUp' = hostUp, spawned' = spawned,
      big' = big, deaths' = deaths, users' = users, keepPrompt, keepBad,
      tell' = tell, kick' = kick, notes' = if (note) 0 else notes,
    }
  }

  // the Stop: past the threshold with no note asked yet, it blocks once (the turn goes on); else the turn ends and the
  // host reports idle
  action TurnEnd(e: int): bool = all {
    e == cur,
    conv.get(e) == "working",
    acted,
    if (big and memo == "none") all {
      memo' = "asked", acted' = false, conv' = conv,
    } else all {
      memo' = memo, acted' = false, conv' = conv.set(e, "idle"),
    },
    pending' = pending, big' = big,
    cur' = cur, hostUp' = hostUp, relaunch' = relaunch, spawned' = spawned,
    told' = told, ignored' = ignored, first' = first,
    keepMsgs, keepHost, keepHold, keepPrompt, keepCounts, keepBad, keepWake,
  }

  action Replace(e: int): bool = all {
    e == cur,
    e < E,
    relaunch,
    conv.get(e) == "idle",
    conv' = conv.set(e, "closed").set(e + 1, "pre"),
    cur' = e + 1,
    relaunch' = false,
    spawned' = true,
    memo' = "none",
    hostUp' = hostUp, pending' = pending, big' = false,
    keepMsgs, keepHost, keepTurn, keepHold, keepPrompt, keepCounts, keepBad, keepWake,
  }

  action Relaunch = {
    val old = cur - 1
    val unproc = outbox.get(old).union(passed.get(old))
    // the start text of the conversation it replaces, when that one never got it
    val left = if (prompt.get(old) == "pending" and not(NO_CARRY_PROMPT)) carried.get(old) else Set()
    val leftText = prompt.get(old) == "pending" and not(NO_CARRY_PROMPT)
    nondet ok = Set(false, true).oneOf()
    nondet launched = Set(false, true).oneOf()
    // the start text: what the replaced conversation never got (take_left_prompt), then the unprocessed inputs, or a
    // notice that some may have been dropped; with nothing carried and messages unread that were delivered (they wake
    // nobody again), the text that tells the new banto of them (delivered_unread, unread_text)
    val text = if (not(ok) or leftText) "pending"
      else if (unproc != Set() and not(NO_CARRY)) "pending"
      else if (unread.exists(m => sent.get(m)) and not(NO_START_TEXT)) "pending"
      else "none"
    val lostNow = (if (ok) unproc else Set()).union(if (prompt.get(old) == "pending") carried.get(old) else Set())
    val kept = left.union(if (ok and not(NO_CARRY)) unproc else Set())
    all {
      spawned,
      conv.get(cur) == "pre",
      ok or fails < FAILS,
      launched or deaths < DEATHS,
      fails' = if (ok) fails else fails + 1,
      deaths' = if (launched) deaths else deaths + 1,
      prompt' = prompt.set(cur, text).set(old, if (prompt.get(old) == "pending") "none" else prompt.get(old)),
      carried' = carried.set(cur, kept),
      badLost' = (badLost or not(lostNow.subseteq(kept))),
      // the old host closes; what it did not process went into the reply
      outbox' = outbox.set(old, Set()),
      passed' = passed.set(old, Set()),
      outStart' = outStart.set(old, false),
      hostUp' = hostUp.set(old, false).set(cur, launched),
      spawned' = false,
      conv' = if (launched) conv else conv.set(cur, "lost"),
      // a failed start clears the hold
      hold' = (hold and launched),
      hostHold' = hostHold,
      cur' = cur, relaunch' = relaunch,
      badPrompt' = badPrompt, misses' = misses, users' = users,
      keepMsgs, keepTurn, keepMemo, keepWake,
    }
  }

  action Claim(e: int): bool = all {
    e == cur,
    conv.get(e) == "pre",
    hostUp.get(e),
    conv' = conv.set(e, "idle"),
    // the new host starts held for the time left
    hostHold' = hostHold.set(e, hold),
    hold' = hold,
    cur' = cur, hostUp' = hostUp, relaunch' = relaunch, spawned' = spawned,
    keepMsgs, keepHost, keepTurn, keepPrompt, keepMemo, keepCounts, keepBad, keepWake,
  }

  action PassPrompt(e: int): bool = all {
    e == cur,
    conv.get(e) == "idle",
    not(relaunch),
    prompt.get(e) == "pending",
    outbox.get(e) == Set(), not(outStart.get(e)),
    outStart' = outStart.set(e, true),
    prompt' = prompt.set(e, "passed"),
    carried' = carried,
    hostHold' = hostHold.set(e, false),
    hold' = false,
    outbox' = outbox, passed' = passed,
    keepMsgs, keepTurn, keepConv, keepMemo, keepCounts, keepBad, keepWake,
  }

  action ReleaseHold(e: int): bool = all {
    e == cur,
    conv.get(e) == "idle",
    not(relaunch),
    prompt.get(e) != "pending",
    hold or hostHold.get(e),
    hostHold' = hostHold.set(e, false),
    hold' = false,
    keepMsgs, keepHost, keepTurn, keepConv, keepPrompt, keepMemo, keepCounts, keepBad, keepWake,
  }

  action Deliver(e: int): bool = all {
    e == cur,
    conv.get(e) == "idle",
    wakers != Set(),
    // relaunch_due: a conversation waiting for its replacement gets nothing
    not(relaunch),
    // prompt_first
    prompt.get(e) != "pending" or NO_PROMPT_FIRST,
    // the hold refuses POST /input with 409 (deferred)
    not(hostHold.get(e)),
    // GET /state: idle with an empty queue
    outbox.get(e) == Set(), not(outStart.get(e)),
    outbox' = outbox.set(e, wakers),
    sent' = M.mapBy(m => sent.get(m) or wakers.contains(m)),
    msg' = msg, outStart' = outStart, passed' = passed,
    keepTurn, keepConv, keepHold, keepPrompt, keepMemo, keepCounts, keepBad, keepWake,
  }

  // the host passes its queue at its idle: the start text first, else the inputs; the first turn of a conversation
  // after a handoff gets handoff::wake's text with the unread counts (also after a /clear or a take-over that tells)
  action HostPass(e: int): bool = {
    val wake = if (not(first.get(e)) and (pending or tell)) unread else Set()
    all {
      e == cur,
      conv.get(e) == "idle",
      outStart.get(e) or outbox.get(e) != Set(),
      if (outStart.get(e)) all {
        told' = told.set(e, told.get(e).union(carried.get(e).exclude(Set(0))).union(wake)),
        outStart' = outStart.set(e, false), outbox' = outbox, passed' = passed,
        badPrompt' = badPrompt,
      } else all {
        told' = told.set(e, told.get(e).union(outbox.get(e).exclude(Set(0))).union(wake)),
        outbox' = outbox.set(e, Set()),
        passed' = passed.set(e, passed.get(e).union(outbox.get(e))),
        outStart' = outStart,
        badPrompt' = (badPrompt or prompt.get(e) == "pending"),
      },
      first' = first.set(e, true),
      pending' = (pending and first.get(e)),
      conv' = conv.set(e, "working"),
      acted' = false,
      ignored' = ignored,
      badLost' = badLost,
      cur' = cur, hostUp' = hostUp, relaunch' = relaunch, spawned' = spawned,
      memo' = memo, big' = big,
      keepMsgs, keepHold, keepPrompt, keepCounts,
      // the first turn uses the start context; its Stop removes the kick mark
      tell' = false, kick' = false, notes' = notes,
    }
  }

  // the user's words: the host takes them unless it is held. An idle current conversation starts a turn with them; a
  // host whose row was closed for the replacement keeps them until its POST /close
  action UserInput(e: int): bool = {
    // the first turn of a conversation with a start context that tells of the unread messages
    val t = tell and e == cur and conv.get(e) == "idle" and not(first.get(e))
    all {
      users < USERS,
      hostUp.get(e),
      not(hostHold.get(e)),
      // (an idle host with a queue passes it first: the words come after it)
      (conv.get(e) == "idle" and outbox.get(e) == Set() and not(outStart.get(e)))
        or (conv.get(e) == "closed" and spawned and e == cur - 1),
      users' = users + 1,
      passed' = passed.set(e, passed.get(e).union(Set(0))),
      if (conv.get(e) == "idle") all {
        conv' = conv.set(e, "working"), acted' = false,
      } else all { conv' = conv, acted' = acted },
      outStart' = outStart, outbox' = outbox,
      told' = if (t) told.set(e, told.get(e).union(unread)) else told,
      first' = if (t) first.set(e, true) else first,
      ignored' = ignored,
      cur' = cur, hostUp' = hostUp, relaunch' = relaunch, spawned' = spawned,
      misses' = misses, deaths' = deaths, fails' = fails,
      keepMsgs, keepHold, keepPrompt, keepMemo, keepBad,
      tell' = if (t) false else tell,
      // the Stop of a turn the user started removes the kick mark
      kick' = if (e == cur and conv.get(e) == "idle") false else kick,
      notes' = notes,
    }
  }

  action HoldExpire = all {
    hold or Es.exists(e => hostHold.get(e)),
    hold' = false,
    hostHold' = Es.mapBy(e => false),
    keepMsgs, keepHost, keepTurn, keepConv, keepPrompt, keepMemo, keepCounts, keepBad, keepWake,
  }

  action HostDie(e: int): bool = all {
    e == cur,
    open(e),
    deaths < DEATHS,
    deaths' = deaths + 1,
    conv' = conv.set(e, "lost"),
    hostUp' = hostUp.set(e, false),
    outbox' = outbox.set(e, Set()), passed' = passed.set(e, Set()), outStart' = outStart.set(e, false),
    cur' = cur, relaunch' = relaunch, spawned' = spawned,
    misses' = misses, fails' = fails, users' = users,
    told' = told, ignored' = ignored, first' = first, acted' = false,
    keepMsgs, keepHold, keepPrompt, keepMemo, keepBad, keepWake,
  }

  // TERM: the user runs /clear at the idle terminal banto (not in the last conversation of the bounds). The
  // SessionStart of the new conversation (handoff::wake): with the mark, it removes it, gives the note and the unread
  // counts as the start context and places the kick mark; the fix does the same without a note when messages delivered
  // to the old conversation are unread
  action Clear(e: int): bool = {
    val t = pending or (not(CLEAR_SILENT) and unread.exists(m => sent.get(m)))
    all {
      TERM,
      e == cur,
      e < E,
      conv.get(e) == "idle",
      outbox.get(e) == Set(), not(outStart.get(e)),
      conv' = conv.set(e, "closed").set(e + 1, "idle"),
      cur' = e + 1,
      hostUp' = hostUp.set(e, false).set(e + 1, true),
      passed' = passed.set(e, Set()),
      outbox' = outbox, outStart' = outStart,
      memo' = "none", big' = false,
      pending' = (pending and WAKE_KEEPS_MARK),
      tell' = t, kick' = t,
      notes' = if (pending) notes + 1 else notes,
      acted' = false, told' = told, ignored' = ignored, first' = first,
      relaunch' = relaunch, spawned' = spawned,
      keepMsgs, keepHold, keepPrompt, keepCounts, keepBad,
    }
  }

  // TERM: the watcher wakes the idle new conversation once for the kick mark; its turn starts with the start context
  action Kick(e: int): bool = all {
    TERM,
    e == cur,
    kick,
    conv.get(e) == "idle",
    outbox.get(e) == Set(), not(outStart.get(e)),
    conv' = conv.set(e, "working"),
    acted' = false,
    told' = if (tell and not(first.get(e))) told.set(e, told.get(e).union(unread)) else told,
    first' = first.set(e, true),
    tell' = false, kick' = false, notes' = notes,
    ignored' = ignored,
    cur' = cur, hostUp' = hostUp, relaunch' = relaunch, spawned' = spawned,
    keepMsgs, keepHost, keepHold, keepPrompt, keepMemo, keepCounts, keepBad,
  }

  // SWAP: bnt banto start --sdk --take-over while the SDK banto lives (not in the last conversation of the bounds): a
  // new host on its own terminal, before its claim; the old rows are closed and the old host gets no more messages
  // (what it had queued or passed stays with it). The fix tells the new conversation of the messages delivered to the
  // old one and unread: a start text when there are some, and the start context of its first turn
  action Swap(e: int): bool = {
    val t = not(SWAP_SILENT)
    val text = if (t and unread.exists(m => sent.get(m))) "pending" else "none"
    all {
      SWAP,
      not(TERM),
      e == cur,
      e < E,
      open(e),
      not(spawned),
      prompt.get(e) != "pending",
      conv' = conv.set(e, "closed").set(e + 1, "pre"),
      cur' = e + 1,
      hostUp' = hostUp.set(e, false).set(e + 1, true),
      outbox' = outbox.set(e, Set()), passed' = passed.set(e, Set()), outStart' = outStart.set(e, false),
      relaunch' = false, spawned' = false,
      // the hold is for the old terminal
      hold' = false, hostHold' = hostHold.set(e, false),
      prompt' = prompt.set(e + 1, text), carried' = carried.set(e + 1, Set()),
      memo' = "none", big' = false, pending' = pending,
      tell' = t, kick' = kick, notes' = notes,
      acted' = false, told' = told, ignored' = ignored, first' = first,
      keepMsgs, keepCounts, keepBad,
    }
  }

  val Finished = not(alive) or (unread == Set() and not(Es.exists(e => conv.get(e) == "working"))
    and not(spawned) and not(Es.exists(e => outStart.get(e) or outbox.get(e) != Set())))
  action Quiet: bool = all {
    Finished,
    keepMsgs, keepHost, keepTurn, keepConv, keepHold, keepPrompt, keepMemo, keepCounts, keepBad, keepWake,
  }

  // The steps the system owes, in one predicate: the banto's turn and its end, the replacement, bnt sdk relaunch, the
  // claim, the start text, the hold's release and its time, the deliveries, the host's passes and the kick (the steps of
  // the environment, such as a post, the context growing, the user's words, a /clear, a take-over, a host that ends,
  // may happen but are not
  // owed). Stuck: none of them can happen, and the run is not finished (the explicit search runs with deadlock
  // checking off, so the bounded property names it)
  val CanStep = Finished or (spawned and conv.get(cur) == "pre") or hold or Es.exists(e => hostHold.get(e))
    or Es.exists(e => e == cur and (
      conv.get(e) == "working"
      or (relaunch and conv.get(e) == "idle" and e < E)
      or (conv.get(e) == "pre" and hostUp.get(e))
      or (conv.get(e) == "idle" and not(relaunch) and prompt.get(e) == "pending" and outbox.get(e) == Set()
        and not(outStart.get(e)))
      or (conv.get(e) == "idle" and wakers != Set() and not(relaunch)
        and (prompt.get(e) != "pending" or NO_PROMPT_FIRST) and not(hostHold.get(e)) and outbox.get(e) == Set()
        and not(outStart.get(e)))
      or (conv.get(e) == "idle" and (outStart.get(e) or outbox.get(e) != Set()))
      or (TERM and kick and conv.get(e) == "idle" and outbox.get(e) == Set() and not(outStart.get(e)))))
  val Stuck = not(CanStep)

  action init = all {
    cur' = 1,
    conv' = Es.mapBy(e => if (e == 1) "idle" else "none"),
    hostUp' = Es.mapBy(e => e == 1),
    relaunch' = false,
    spawned' = false,
    hold' = false,
    hostHold' = Es.mapBy(e => false),
    prompt' = Es.mapBy(e => "none"),
    carried' = Es.mapBy(e => Set()),
    memo' = "none",
    pending' = false,
    big' = false,
    msg' = M.mapBy(m => "none"),
    sent' = M.mapBy(m => false),
    outStart' = Es.mapBy(e => false),
    outbox' = Es.mapBy(e => Set()),
    passed' = Es.mapBy(e => Set()),
    told' = Es.mapBy(e => Set()),
    ignored' = Es.mapBy(e => Set()),
    first' = Es.mapBy(e => e == 1),
    acted' = false,
    misses' = 0,
    deaths' = 0,
    fails' = 0,
    users' = 0,
    badPrompt' = false,
    badLost' = false,
    age' = 0,
    tell' = false,
    kick' = false,
    notes' = 0,
  }

  pure def min(a: int, b: int): int = if (a < b) a else b

  // the clock: after a replacement, it ages while a message is unread and the banto is alive (one party, so every step
  // counts)
  action tick: bool = all {
    age' = if (K_READ >= 0 and cur > 1 and unread != Set() and alive) min(age + 1, K_READ + 1) else 0,
  }

  action system = {
    nondet m = M.oneOf()
    nondet e = Es.oneOf()
    any {
      Post(m), ContextGrow, BantoTurn(e), TurnEnd(e), Replace(e), Relaunch, Claim(e), PassPrompt(e), ReleaseHold(e),
      Deliver(e), HostPass(e), UserInput(e), HoldExpire, HostDie(e), Clear(e), Kick(e), Swap(e), Quiet,
    }
  }

  // one step that takes action a (the tests use it to pick the action)
  action by(a: bool): bool = all { a, tick }

  action step = all { system, tick }

  // ---- properties (stage 20a, 5.2: 19 to 21) ----
  // 19. at a replacement, the inputs the old host did not process go into the new conversation's start text (or,
  // when the old host does not answer, a notice that some may have been dropped)
  val NoInputLostOnRelaunch = not(badLost)
  // 20. a conversation with a start text gets no message before it
  val PromptBeforeMessages = not(badPrompt)
  // 21. after a replacement, an unread message is read within K_READ steps while the banto lives (and the run does
  // not stop before)
  // (also after a /clear of a terminal banto and a take-over)
  val NewBantoReadsWithinK = K_READ < 0 or (age <= K_READ and not(cur > 1 and unread != Set() and alive and Stuck))
  // a terminal banto's note is given at most once: the SessionStart that gives it removes the mark
  val NoteGivenOnce = notes <= 1

  val Safety = NoInputLostOnRelaunch and PromptBeforeMessages and NoteGivenOnce
  val Bounded = NewBantoReadsWithinK

  val TypeOK = all {
    cur.in(Es),
    conv.in(setOfMaps(Es, Set("none", "pre", "idle", "working", "closed", "lost"))),
    hostUp.in(setOfMaps(Es, Set(false, true))),
    relaunch.in(Set(false, true)),
    spawned.in(Set(false, true)),
    hold.in(Set(false, true)),
    hostHold.in(setOfMaps(Es, Set(false, true))),
    prompt.in(setOfMaps(Es, Set("none", "pending", "passed"))),
    carried.in(setOfMaps(Es, powerset(Inputs))),
    memo.in(Set("none", "asked", "placed")),
    pending.in(Set(false, true)),
    big.in(Set(false, true)),
    msg.in(setOfMaps(M, Set("none", "unread", "read"))),
    sent.in(setOfMaps(M, Set(false, true))),
    outStart.in(setOfMaps(Es, Set(false, true))),
    outbox.in(setOfMaps(Es, powerset(Inputs))),
    passed.in(setOfMaps(Es, powerset(Inputs))),
    told.in(setOfMaps(Es, powerset(M))),
    ignored.in(setOfMaps(Es, powerset(M))),
    first.in(setOfMaps(Es, Set(false, true))),
    acted.in(Set(false, true)),
    misses.in(0.to(MISS)),
    deaths.in(0.to(DEATHS)),
    fails.in(0.to(FAILS)),
    users.in(0.to(USERS)),
    badPrompt.in(Set(false, true)),
    badLost.in(Set(false, true)),
    age.in(0.to(if (K_READ < 0) 0 else K_READ + 1)),
    tell.in(Set(false, true)),
    kick.in(Set(false, true)),
    notes.in(0.to(E)),
  }

  val Lemmas = all {
    // the rows: those before cur are closed or lost, those after it are none
    Es.forall(e => e < cur implies Set("closed", "lost").contains(conv.get(e))),
    Es.forall(e => e > cur implies (conv.get(e) == "none" and prompt.get(e) == "none" and not(hostUp.get(e)))),
    conv.get(cur) != "none",
    conv.get(cur) != "closed",
    // a host is up for an open row, and for the row closed for a replacement until bnt sdk relaunch closes it
    Es.forall(e => open(e) implies hostUp.get(e)),
    Es.forall(e => hostUp.get(e) implies (e == cur or (spawned and e == cur - 1))),
    Es.forall(e => (e == cur and conv.get(e) == "lost") implies not(hostUp.get(e))),
    // the first conversation has no start text; a start text is pending only for a row after bnt sdk relaunch
    prompt.get(1) == "none",
    Es.forall(e => prompt.get(e) == "pending" implies ((e == cur and not(spawned)) or (spawned and e == cur - 1))),
    // the replacement: spawned only for a new row before its claim, with no start text yet
    spawned implies (cur > 1 and conv.get(cur) == "pre" and not(hostUp.get(cur)) and prompt.get(cur) == "none"),
    (conv.get(cur) == "pre" and not(spawned)) implies hostUp.get(cur),
    // a host's queue only while it is up; nothing is queued for a row before the start text is passed
    Es.forall(e => not(hostUp.get(e)) implies (outbox.get(e) == Set() and passed.get(e) == Set() and not(outStart.get(e)))),
    Es.forall(e => not(open(e) or conv.get(e) == "closed") implies (outbox.get(e) == Set() and not(outStart.get(e)))),
    Es.forall(e => outStart.get(e) implies (e == cur and conv.get(e) == "idle" and not(relaunch))),
    // (the user's words may come before it when the hold failed or ran out; they are not messages)
    Es.forall(e => prompt.get(e) == "pending" implies (outbox.get(e) == Set() and passed.get(e).subseteq(Set(0))
      and not(outStart.get(e)))),
    // what a host holds was delivered (a message) or is the user's words
    Es.forall(e => outbox.get(e).union(passed.get(e)).forall(m => m == 0 or (sent.get(m) and msg.get(m) != "none"))),
    Es.forall(e => carried.get(e).forall(m => m == 0 or msg.get(m) != "none")),
    // the turn
    acted implies conv.get(cur) == "working",
    relaunch implies memo == "placed",
    // the terminal path: a kick and a given note only for a terminal banto; a placed note was not given yet
    TERM implies (not(relaunch) and not(spawned) and Es.forall(e => prompt.get(e) == "none")),
    kick implies TERM,
    notes > 0 implies TERM,
    (TERM and pending) implies notes == 0,
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// Two messages, one miss, one host that ends, one call to a host that fails, the user's words once

// the safety properties (the inductive invariant Ind) with three conversations (two replacements)
module HandoffBase {
  import Handoff(E = 3, M = 1.to(2), MISS = 1, MISS_UNTIL = 3, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = -1,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*

  // the user's words start a turn; past the threshold the Stop asks for the note once, and the turn goes on
  run stopAsksForTheNoteTest =
    init
      .then(by(ContextGrow))
      .then(by(UserInput(1)))
      .expect(conv.get(1) == "working" and passed.get(1) == Set(0))
      .then(by(BantoTurn(1)))
      .then(by(TurnEnd(1)))
      .expect(memo == "asked" and conv.get(1) == "working" and Safety)

  // a new conversation with a start text gets no message before it: the delivery waits
  run deliveryWaitsForTheStartTextTest =
    init
      .then(by(Post(1)))
      .then(by(ContextGrow))
      .then(by(UserInput(1)))
      .then(by(BantoTurn(1)))
      .then(by(TurnEnd(1)))
      .then(by(BantoTurn(1)))
      .then(by(TurnEnd(1)))
      .expect(memo == "placed" implies relaunch)
}

// every reachable state with one replacement, the bounded property (the banto may miss only in the first
// conversation)
module HandoffAll {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 1, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = 10,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

// broken variants: each must break its property
module HandoffNoCarry {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 2, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = -1,
    NO_CARRY = true, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

module HandoffNoPromptFirst {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 2, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = -1,
    NO_CARRY = false, NO_PROMPT_FIRST = true, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

module HandoffNoCarryPrompt {
  import Handoff(E = 3, M = Set(1), MISS = 0, MISS_UNTIL = 0, DEATHS = 0, FAILS = 1, USERS = 2, K_READ = -1,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = true,
    TERM = false, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

module HandoffNoStartText {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 1, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = 10,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = true, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

// the terminal path and the take-over: the safety properties (the inductive invariant Ind) with three conversations
module HandoffTermBase {
  import Handoff(E = 3, M = 1.to(2), MISS = 1, MISS_UNTIL = 3, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = -1,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = true, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*

}

module HandoffSwapBase {
  import Handoff(E = 3, M = 1.to(2), MISS = 1, MISS_UNTIL = 3, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = -1,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = true, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

// every reachable state of the terminal path with one /clear, and of one take-over, the bounded property
module HandoffTerm {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 1, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = 10,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = true, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

module HandoffSwap {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 1, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = 10,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = true, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

// broken variant: two /clears give the same note twice
module HandoffWakeKeepsMark {
  import Handoff(E = 3, M = Set(1), MISS = 0, MISS_UNTIL = 0, DEATHS = 0, FAILS = 0, USERS = 1, K_READ = -1,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = true, SWAP = false, WAKE_KEEPS_MARK = true, CLEAR_SILENT = false, SWAP_SILENT = false).*
}

// broken variant: a /clear without a note gives the new conversation nothing
module HandoffClearSilent {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 1, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = 10,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = true, SWAP = false, WAKE_KEEPS_MARK = false, CLEAR_SILENT = true, SWAP_SILENT = false).*
}

// broken variant: a take-over puts no start text
module HandoffSwapSilent {
  import Handoff(E = 2, M = 1.to(2), MISS = 1, MISS_UNTIL = 1, DEATHS = 1, FAILS = 1, USERS = 1, K_READ = 10,
    NO_CARRY = false, NO_PROMPT_FIRST = false, NO_START_TEXT = false, NO_CARRY_PROMPT = false,
    TERM = false, SWAP = true, WAKE_KEEPS_MARK = false, CLEAR_SILENT = false, SWAP_SILENT = true).*
}

// RoleBind: the binding of a role's terminal (lead, worker, reviewer) to its agent session when bnt restarts a role
// whose agent died on its saved session (`claude --resume <id>`; docs/decisions/20261208-resume-dead-role.md). It
// is apart from the banto's handoff above: it shares no state with it, so the instances above stay as they were.
//
// | action | Rust |
// |---|---|
// | Launch(r) | workercmd::run_worker, cmd_reviewer and lifecycle::reopen_launch: register_term (a new bind, no session) and, for a resume (r), context::mark_resume of the saved session; launch::start_role starts the agent |
// | SessionStart(src, s, m) | hook.rs session_start -> context::bind_session with source src, session s and permission mode m: the launched agent, or a child agent in its Bash (it inherits BANTO_BIND) |
// | GiveUp | launch::start_role: the resume did not bind (workers::wait_started: the mark is refused, or the limit passed), so the terminal is stopped and the role launched fresh with a new bind |
//
// Sessions: SAVED (1) is the role's saved session, 2 any other (a child's, a new one). Modes: "auto" (the launch's)
// and "other". The mark: 0 none, SAVED, REFUSED (context::RESUME_REFUSED).
// What the model leaves out: the trust prompt and the screen (workers::wait_started), the rebinds of a bound session
// (clear, compact, resume from the same agent pid), and whether claude takes the resumed transcript (unverified).
module RoleBind {
  // broken variant: a resume binds a marked bind whatever its session and mode
  const ANY_RESUME: bool
  // the steps a resume launch waits for its binding before it gives up (the start limit)
  const K: int

  pure val SAVED = 1
  pure val REFUSED = -1
  pure val Sessions = Set(1, 2)
  pure val Modes = Set("auto", "other")
  pure val Sources = Set("startup", "resume")

  // "none" before the launch, "resume" (a launch on the saved session), "fresh"
  var launch: str
  var mark: int
  // the session bound to the bind (0: none), the source that bound it ("none" when not bound) and its mode
  var bound: int
  var via: str
  var boundMode: str
  // the steps a resume launch has waited without a binding
  var age: int

  action init = all {
    launch' = "none",
    mark' = 0,
    bound' = 0,
    via' = "none",
    boundMode' = "none",
    age' = 0,
  }

  action Launch(r: bool): bool = all {
    launch == "none",
    launch' = if (r) "resume" else "fresh",
    mark' = if (r) SAVED else 0,
    bound' = 0,
    via' = "none",
    boundMode' = "none",
    age' = 0,
  }

  // bind_session on a bind not bound yet
  action SessionStart(src: str, s: int, m: str): bool = all {
    launch != "none",
    bound == 0,
    // past the limit the launch no longer waits (GiveUp)
    not(launch == "resume" and age >= K),
    if (mark != 0 and src == "resume" and (ANY_RESUME or (s == mark and m == "auto"))) all {
      bound' = s,
      via' = "resume",
      boundMode' = m,
      mark' = 0,
    } else if (mark != 0 and src == "resume" and s == mark) all {
      // the saved session in another mode: refused, nothing binds the bind any more
      bound' = 0,
      via' = "none",
      boundMode' = "none",
      mark' = REFUSED,
    } else if (mark == 0 and src == "startup") all {
      bound' = s,
      via' = "startup",
      boundMode' = m,
      mark' = 0,
    } else all {
      bound' = bound,
      via' = via,
      boundMode' = boundMode,
      mark' = mark,
    },
    launch' = launch,
    age' = if (launch == "resume") age + 1 else 0,
  }

  // the resume did not bind: refused at once, or at the limit
  action GiveUp: bool = all {
    launch == "resume",
    bound == 0,
    mark == REFUSED or age >= K,
    launch' = "fresh",
    mark' = 0,
    bound' = 0,
    via' = "none",
    boundMode' = "none",
    age' = 0,
  }

  action step = any {
    nondet r = oneOf(Set(false, true))
    Launch(r),
    nondet src = oneOf(Sources)
    nondet s = oneOf(Sessions)
    nondet m = oneOf(Modes)
    SessionStart(src, s, m),
    GiveUp,
  }

  // a resume binds only the marked bind, with its saved session in the launch's mode (a child `claude --resume` of
  // another session, or the saved one in its old mode, never takes a role's binding)
  val ResumeBindsOwnSession = via == "resume" implies (launch == "resume" and bound == SAVED and boundMode == "auto")
  // a resume launch is bound only by its resume (a startup does not take a marked bind)
  val NoStartupOnResume = launch == "resume" implies via != "startup"
  // a resume launch waits at most K steps before it starts fresh
  val GivesUpWithinK = age <= K

  val Safety = ResumeBindsOwnSession and NoStartupOnResume
  val Bounded = GivesUpWithinK

  val TypeOK = all {
    launch.in(Set("none", "resume", "fresh")),
    mark.in(Set(REFUSED, 0, SAVED)),
    bound.in(Set(0).union(Sessions)),
    via.in(Set("none", "startup", "resume")),
    boundMode.in(Set("none").union(Modes)),
    age.in(0.to(K)),
  }

  val Lemmas = all {
    launch == "none" implies (mark == 0 and bound == 0 and age == 0),
    mark != 0 implies (launch == "resume" and bound == 0),
    // a resume launch keeps its mark until it binds
    (launch == "resume" and bound == 0) implies mark != 0,
    (bound == 0) == (via == "none"),
    (bound == 0) == (boundMode == "none"),
    via == "startup" implies launch == "fresh",
    age > 0 implies launch == "resume",
  }

  val Ind = TypeOK and Lemmas and Safety
}

// the safety properties (the inductive invariant Ind)
module RoleBindBase {
  import RoleBind(ANY_RESUME = false, K = 3).*

  // a child's resume of another session and the saved session in another mode do not bind; the launch gives up and
  // a fresh session binds
  run refusedResumeStartsFreshTest =
    init
      .then(Launch(true))
      .then(SessionStart("resume", 2, "auto"))
      .expect(bound == 0 and mark == SAVED)
      .then(SessionStart("startup", 2, "auto"))
      .expect(bound == 0)
      .then(SessionStart("resume", SAVED, "other"))
      .expect(bound == 0 and mark == REFUSED)
      .then(GiveUp)
      .then(SessionStart("startup", 2, "auto"))
      .expect(via == "startup" and launch == "fresh" and Safety)

  // the saved session in the launch's mode binds the marked bind
  run resumeBindsTest =
    init
      .then(Launch(true))
      .then(SessionStart("resume", SAVED, "auto"))
      .expect(via == "resume" and bound == SAVED and mark == 0 and Safety)
}

// every reachable state, the bounded property
module RoleBindAll {
  import RoleBind(ANY_RESUME = false, K = 3).*
}

// broken variant: a resume binds any marked bind
module RoleBindAnyResume {
  import RoleBind(ANY_RESUME = true, K = 3).*
}
