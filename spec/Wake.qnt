// -*- mode: Bluespec; -*-
// Wake: why and how the banto is woken, on its two paths.
//
// A terminal banto has the watcher (bnt hook watch, an asyncRewake hook that ends with exit 2); an Agent SDK banto has
// its host, which runs bnt sdk tick while idle and gets its unread messages at its idle (sdk::after_idle). Both ask
// the one judgment wake::due and write a reason's mark with wake::mark. The watcher gives every due reason in one exit
// 2 and marks just before it; the tick gives one reason and marks only after the host took the input (Posted). This
// module is the code after stage 20b (fc6fe3d).
//
// Actions and the Rust functions they stand for (docs/decisions/20261126-quint-spec.md):
//
// | action | Rust |
// |---|---|
// | Post(m) | message::insert_message of a message that wakes the banto (message::wakes_banto) |
// | Raise(x) | a time-based reason becomes due: deliver::stale_wake, heldpr::wake; the kick (meta banto_kick) |
// | Answer(a) | ask::transition (the user answers in ui); deliver::wake_ask for an SDK banto |
// | Minute(a) | time passes: askrelay::rewake_due (3 min after the answer, then every 10 min) |
// | WatchSee | hook.rs Watch::check: wake::due with Surface::Terminal, then the settle |
// | WatchWake | hook.rs Watch::check after the settle: wake::due again, wake::mark of each reason, exit 2 |
// | SdkIdle | sdk::after_idle: message::banto_wakers, deliver::redeliver -> sdk::deliver; the mark is the sent delivery |
// | SdkTick | sdk tick: wake::due with Surface::Sdk, the delivery lock, wake::again, the input, wake::mark after Posted |
// | BantoRead | the banto's bnt inbox (its messages read) and its post answer of an answered ask (ask::Relayed) |
// | BantoStop | askrelay::stop (the banto's Stop check): blocks once for unrelayed asks newer than the last block |
// | BantoTurn | a turn the banto starts by itself (the user types) |
// | BantoDie | the banto's conversation ends |
//
// What the model leaves out (also in the decision record):
// - The watcher's exit 2 reaches the banto: the watcher ends only with its banto's conversation. The watcher marks
//   before its exit, so a watcher killed alone between them would leave a mark with no wake (stage 20b3, 6).
// - A reason's payload (which messages, which PR) is one flag per reason; the order of the wake text is not modeled.
// - The kick (after /clear) is a reason only the watcher gives; it is raised once.
// - The free slot (queue::wake_scan) is left out: both paths give it as they give the stale notice and the held PR (a
//   time-based reason with a mark; the tick gives it last), and one more such reason made the state too large for
//   the explicit search.
module Wake {
  // the messages to the banto that wake it (question, final, a declaration, an info with --wake)
  const M: Set[int]
  // the asks the user answers
  const A: Set[int]
  // how many turns the banto may end without relaying an answered ask
  const MISS: int
  const DEATHS: int
  // askrelay::REWAKE_MAX
  const REWAKE_MAX: int
  // the bound of AnsweredAskRelayedWithinK (steps); -1 turns the clock off
  const K_ASK: int

  // Broken variants
  // the watcher does not mark the unread messages it woke for (each later read wakes again)
  const NO_UNREAD_MARK: bool
  // the tick marks a reason before the host took the input
  const MARK_BEFORE_POST: bool
  // the tick skips the held PR reason
  const SDK_SKIPS_HELD: bool
  // no rewake for an answered ask
  const NO_REWAKE: bool

  // "term" or "sdk", chosen at init
  var surf: str
  // the banto: "idle", "working" or "gone"
  var banto: str
  // a wake given to the banto that it has not acted on (exit 2 or a Posted input)
  var woke: bool
  // the messages: "none", "unread", "read"; the mark (a sent delivery); how many wakes named it
  var msg: int -> str
  var marked: int -> bool
  var wakes: int -> int
  // the time-based reasons ("stale", "held") and the kick: raised and marked
  var raised: str -> bool
  var rmark: str -> bool
  var rgiven: str -> int
  // the asks: "none", "answered", "relayed"; the rewakes marked and given; a rewake is due by time
  var ask: int -> str
  var rw: int -> int
  var rwGiven: int -> int
  var rwDue: int -> bool
  // the largest ask the Stop check named (meta ask_relay_stop)
  var stopLast: int
  // the watcher: "off" (not running), "poll", "settle"
  var watcher: str
  var misses: int
  var deaths: int
  // steps an answered ask has been unrelayed with the banto alive
  var askAge: int -> int

  pure val Timed = Set("stale", "held")
  pure val Reasons = Set("unread", "stale", "rewake", "held", "kick")

  def alive: bool = banto != "gone"
  def wakers: Set[int] = M.filter(m => msg.get(m) == "unread" and not(marked.get(m)))
  def unrelayed: Set[int] = A.filter(a => ask.get(a) == "answered")
  def rewakeDue: Set[int] = A.filter(a => ask.get(a) == "answered" and rwDue.get(a) and rw.get(a) < REWAKE_MAX and not(NO_REWAKE))
  def timedDue(x: str): bool = raised.get(x) and not(rmark.get(x))

  // the reasons that are due in the ledger (the one judgment, wake::due's parts)
  val Due: Set[str] = Reasons.filter(x =>
    if (x == "unread") wakers != Set()
    else if (x == "rewake") rewakeDue != Set()
    else timedDue(x))

  // what the watcher gives (Surface::Terminal: every due reason; it runs only for a terminal banto)
  val TermGives: Set[str] = Due
  // what the SDK path gives over its idles and ticks: unread at the idle, then the tick's order rewake, stale, held
  // (wake::due with Surface::Sdk); never the kick
  val SdkGives: Set[str] = Due.filter(x => x != "kick" and not(SDK_SKIPS_HELD and x == "held"))
  // the reason the next tick gives
  val tickPick: Set[str] = {
    val order = if (rewakeDue != Set()) Set("rewake")
      else if (timedDue("stale")) Set("stale")
      else if (timedDue("held") and not(SDK_SKIPS_HELD)) Set("held")
      else Set()
    order
  }

  action keepAsk = all { ask' = ask, rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopLast' = stopLast }
  action keepMsg = all { msg' = msg, marked' = marked, wakes' = wakes }
  action keepReason = all { raised' = raised, rmark' = rmark, rgiven' = rgiven }
  action keepRest = all { misses' = misses, deaths' = deaths }

  action Post(m: int): bool = all {
    msg.get(m) == "none",
    msg' = msg.set(m, "unread"),
    marked' = marked, wakes' = wakes,
    banto' = banto, woke' = woke, watcher' = watcher,
    keepAsk, keepReason, keepRest,
  }

  action Raise(x: str): bool = all {
    not(raised.get(x)),
    x != "kick" or surf == "term",
    raised' = raised.set(x, true),
    rmark' = rmark, rgiven' = rgiven,
    banto' = banto, woke' = woke, watcher' = watcher,
    keepMsg, keepAsk, keepRest,
  }

  // the user answers; an SDK banto is woken at once (wake_ask, a Posted input); a terminal banto is not
  action Answer(a: int): bool = all {
    ask.get(a) == "none",
    ask' = ask.set(a, "answered"),
    if (surf == "sdk" and banto == "idle") all { banto' = "working", woke' = true }
    else all { banto' = banto, woke' = woke },
    rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopLast' = stopLast,
    watcher' = watcher, keepMsg, keepReason, keepRest,
  }

  action Minute(a: int): bool = all {
    ask.get(a) == "answered",
    not(rwDue.get(a)),
    rw.get(a) < REWAKE_MAX,
    rwDue' = rwDue.set(a, true),
    ask' = ask, rw' = rw, rwGiven' = rwGiven, stopLast' = stopLast,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepReason, keepRest,
  }

  // the watcher reads the reasons; when some are due it settles (WATCH_SETTLE_MS) before it reads them again
  action WatchSee: bool = all {
    surf == "term",
    watcher == "poll",
    TermGives != Set(),
    watcher' = "settle",
    banto' = banto, woke' = woke, keepMsg, keepAsk, keepReason, keepRest,
  }

  // wake: every reason still due is marked, then exit 2 wakes the banto and the watcher ends
  action WatchWake: bool = all {
    surf == "term",
    watcher == "settle",
    val give = TermGives
    all {
      watcher' = if (give == Set()) "poll" else "off",
      banto' = if (give == Set()) banto else "working",
      woke' = (woke or give != Set()),
      marked' = if (give.contains("unread") and not(NO_UNREAD_MARK)) M.mapBy(m => marked.get(m) or wakers.contains(m)) else marked,
      wakes' = if (give.contains("unread")) M.mapBy(m => if (wakers.contains(m)) wakes.get(m) + 1 else wakes.get(m)) else wakes,
      rmark' = Timed.union(Set("kick")).mapBy(x => rmark.get(x) or give.contains(x)),
      rgiven' = Timed.union(Set("kick")).mapBy(x => if (give.contains(x)) rgiven.get(x) + 1 else rgiven.get(x)),
      rw' = if (give.contains("rewake")) A.mapBy(a => if (rewakeDue.contains(a)) rw.get(a) + 1 else rw.get(a)) else rw,
      rwGiven' = if (give.contains("rewake")) A.mapBy(a => if (rewakeDue.contains(a)) rwGiven.get(a) + 1 else rwGiven.get(a)) else rwGiven,
      rwDue' = if (give.contains("rewake")) A.mapBy(a => if (rewakeDue.contains(a)) false else rwDue.get(a)) else rwDue,
    },
    msg' = msg, raised' = raised, ask' = ask, stopLast' = stopLast, keepRest,
  }

  // the SDK banto's idle: its unread wakers are delivered (Posted, then the sent mark) or the host closed (nothing)
  action SdkIdle: bool = all {
    surf == "sdk",
    banto == "idle",
    wakers != Set(),
    nondet posted = Set(false, true).oneOf()
    all {
      posted or deaths < DEATHS,
      banto' = if (posted) "working" else banto,
      woke' = (woke or posted),
      marked' = if (posted or MARK_BEFORE_POST) M.mapBy(m => marked.get(m) or wakers.contains(m)) else marked,
      wakes' = if (posted) M.mapBy(m => if (wakers.contains(m)) wakes.get(m) + 1 else wakes.get(m)) else wakes,
      // a host that closed ends the conversation
      deaths' = if (posted) deaths else deaths + 1,
      misses' = misses,
    },
    msg' = msg, watcher' = watcher, keepAsk, keepReason,
  }

  // one tick: the first due reason in the tick's order, read again inside the lock, given as one input
  action SdkTick: bool = all {
    surf == "sdk",
    banto == "idle",
    tickPick != Set(),
    nondet x = tickPick.oneOf()
    nondet posted = Set(false, true).oneOf()
    val markIt = posted or MARK_BEFORE_POST
    all {
      posted or deaths < DEATHS,
      banto' = if (posted) "working" else banto,
      woke' = (woke or posted),
      rmark' = if (x != "rewake" and markIt) rmark.set(x, true) else rmark,
      rgiven' = if (x != "rewake" and posted) rgiven.set(x, rgiven.get(x) + 1) else rgiven,
      rw' = if (x == "rewake" and markIt) A.mapBy(a => if (rewakeDue.contains(a)) rw.get(a) + 1 else rw.get(a)) else rw,
      rwGiven' = if (x == "rewake" and posted) A.mapBy(a => if (rewakeDue.contains(a)) rwGiven.get(a) + 1 else rwGiven.get(a)) else rwGiven,
      rwDue' = if (x == "rewake" and markIt) A.mapBy(a => if (rewakeDue.contains(a)) false else rwDue.get(a)) else rwDue,
      deaths' = if (posted) deaths else deaths + 1,
      misses' = misses,
    },
    raised' = raised, ask' = ask, stopLast' = stopLast, watcher' = watcher, keepMsg,
  }

  // the banto works: it reads its messages and relays the answered asks, or, up to MISS times in a run, ends the work
  // without doing so (a turn spent on something else)
  action BantoRead: bool = all {
    banto == "working",
    M.exists(m => msg.get(m) == "unread") or unrelayed != Set() or woke,
    nondet act = Set(false, true).oneOf()
    all {
      act or misses < MISS,
      misses' = if (act) misses else misses + 1,
      ask' = if (act) A.mapBy(a => if (ask.get(a) == "answered") "relayed" else ask.get(a)) else ask,
      msg' = if (act) M.mapBy(m => if (msg.get(m) == "unread") "read" else msg.get(m)) else msg,
    },
    woke' = false,
    marked' = marked, wakes' = wakes, banto' = banto, watcher' = watcher,
    rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopLast' = stopLast, deaths' = deaths, keepReason,
  }

  // the Stop check blocks once for unrelayed asks newer than the last block; else the turn ends and a terminal
  // banto's watcher starts
  action BantoStop: bool = {
    val newest = unrelayed.fold(0, (s, a) => if (a > s) a else s)
    all {
      banto == "working",
      not(woke),
      if (newest > stopLast) all { banto' = banto, stopLast' = newest, watcher' = watcher, woke' = true }
      else all {
        banto' = "idle", stopLast' = stopLast, woke' = woke,
        watcher' = if (surf == "term") "poll" else watcher,
      },
      ask' = ask, rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, keepMsg, keepReason, keepRest,
    }
  }

  action BantoTurn: bool = all {
    banto == "idle",
    misses < MISS,
    misses' = misses + 1,
    banto' = "working",
    deaths' = deaths, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason,
  }

  action BantoDie: bool = all {
    alive,
    deaths < DEATHS,
    deaths' = deaths + 1,
    banto' = "gone",
    watcher' = "off",
    woke' = false,
    misses' = misses, keepMsg, keepAsk, keepReason,
  }

  val Finished = not(alive) or (M.forall(m => msg.get(m) != "unread") and unrelayed == Set() and Due == Set() and not(woke))
  action Quiet: bool = all {
    Finished,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest,
  }

  // The steps the system owes, in one predicate: time passing for a rewake, the watcher's and the tick's steps, the
  // SDK idle's delivery, the banto's read and turn end (the steps of the environment, such as a post, an answer, a
  // turn the banto starts by itself or a death, may happen but are not owed). Stuck: none of them can happen, and the
  // run is not finished (the explicit search runs with deadlock checking off, so the bounded property names it)
  val CanStep =
    A.exists(a => ask.get(a) == "answered" and not(rwDue.get(a)) and rw.get(a) < REWAKE_MAX)
    or (surf == "term" and watcher == "poll" and TermGives != Set())
    or (surf == "term" and watcher == "settle")
    or (surf == "sdk" and banto == "idle" and (wakers != Set() or tickPick != Set()))
    or banto == "working"
    or Finished
  val Stuck = not(CanStep)

  action initWith(s: str): bool = all {
    surf' = s,
    banto' = "idle",
    woke' = false,
    msg' = M.mapBy(m => "none"),
    marked' = M.mapBy(m => false),
    wakes' = M.mapBy(m => 0),
    raised' = Timed.union(Set("kick")).mapBy(x => false),
    rmark' = Timed.union(Set("kick")).mapBy(x => false),
    rgiven' = Timed.union(Set("kick")).mapBy(x => 0),
    ask' = A.mapBy(a => "none"),
    rw' = A.mapBy(a => 0),
    rwGiven' = A.mapBy(a => 0),
    rwDue' = A.mapBy(a => false),
    stopLast' = 0,
    watcher' = if (s == "term") "poll" else "off",
    misses' = 0,
    deaths' = 0,
    askAge' = A.mapBy(a => 0),
  }

  action init = {
    nondet s = Set("term", "sdk").oneOf()
    initWith(s)
  }

  pure def min(a: int, b: int): int = if (a < b) a else b

  action tick: bool = all {
    askAge' = A.mapBy(a => if (K_ASK >= 0 and ask.get(a) == "answered" and alive) min(askAge.get(a) + 1, K_ASK + 1) else askAge.get(a)),
  }

  action system = {
    nondet m = M.oneOf()
    nondet a = A.oneOf()
    nondet x = Timed.union(Set("kick")).oneOf()
    any {
      Post(m), Raise(x), Answer(a), Minute(a),
      WatchSee, WatchWake, SdkIdle, SdkTick,
      BantoRead, BantoStop, BantoTurn, BantoDie,
      Quiet,
    }
  }

  // one step that takes action a (the tests use it to pick the action)
  action by(a: bool): bool = all { a, tick, surf' = surf }

  action step = all { system, tick, surf' = surf }

  // ---- properties (stage 20a, 5.2: 7 to 10) ----
  // 7. one message wakes the banto at most once, whichever path
  val OneWakePerMessage = M.forall(m => wakes.get(m) <= 1)
  // 8. a mark is written only for a wake the banto got
  val WokenIsReceived = M.forall(m => marked.get(m) implies wakes.get(m) >= 1)
    and Timed.union(Set("kick")).forall(x => rmark.get(x) implies rgiven.get(x) >= 1)
    and A.forall(a => rw.get(a) == rwGiven.get(a))
  // 9. the path the banto is on gives the same reasons as the one judgment (the kick only on the terminal)
  val BothSurfacesAgree = if (surf == "term") TermGives == Due else SdkGives == Due.filter(x => x != "kick")
  // 10. an answered ask is relayed within K_ASK steps while the banto lives (and the run does not stop before)
  val AnsweredAskRelayedWithinK = K_ASK < 0 or A.forall(a => askAge.get(a) <= K_ASK and not(ask.get(a) == "answered" and alive and Stuck))

  val Safety = OneWakePerMessage and WokenIsReceived and BothSurfacesAgree
  val Bounded = AnsweredAskRelayedWithinK

  val TypeOK = all {
    surf.in(Set("term", "sdk")),
    banto.in(Set("idle", "working", "gone")),
    woke.in(Set(false, true)),
    msg.in(setOfMaps(M, Set("none", "unread", "read"))),
    marked.in(setOfMaps(M, Set(false, true))),
    wakes.in(setOfMaps(M, 0.to(2))),
    raised.in(setOfMaps(Timed.union(Set("kick")), Set(false, true))),
    rmark.in(setOfMaps(Timed.union(Set("kick")), Set(false, true))),
    rgiven.in(setOfMaps(Timed.union(Set("kick")), 0.to(2))),
    ask.in(setOfMaps(A, Set("none", "answered", "relayed"))),
    rw.in(setOfMaps(A, 0.to(REWAKE_MAX))),
    rwGiven.in(setOfMaps(A, 0.to(REWAKE_MAX))),
    rwDue.in(setOfMaps(A, Set(false, true))),
    stopLast.in(0.to(A.fold(0, (s, a) => if (a > s) a else s))),
    watcher.in(Set("off", "poll", "settle")),
    misses.in(0.to(MISS)),
    deaths.in(0.to(DEATHS)),
    askAge.in(setOfMaps(A, 0.to(if (K_ASK < 0) 0 else K_ASK + 1))),
  }

  val Lemmas = all {
    // a mark only on a posted message; a message marked was woken for exactly once
    M.forall(m => msg.get(m) == "none" implies (not(marked.get(m)) and wakes.get(m) == 0)),
    M.forall(m => wakes.get(m) >= 1 implies marked.get(m)),
    // a reason given was marked; the kick only on the terminal
    Timed.union(Set("kick")).forall(x => rgiven.get(x) >= 1 implies rmark.get(x)),
    Timed.union(Set("kick")).forall(x => rmark.get(x) implies raised.get(x)),
    raised.get("kick") implies surf == "term",
    // only a terminal banto has a watcher, and only while it lives
    (surf == "sdk" or not(alive)) implies watcher == "off",
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// Two messages to the banto, one ask (three rewakes at most), both surfaces (chosen at init), one death, two turns the
// banto ends without relaying an ask

// the safety properties (the inductive invariant Ind); the clock is off (K = -1)
module WakeBase {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false).*

  // a terminal banto: the watcher settles, marks the message and wakes the banto once; a later read does not wake again
  run watcherWakesOnceTest =
    initWith("term")
      .then(by(BantoTurn))
      .then(by(BantoStop))
      .then(by(Post(1)))
      .then(by(WatchSee))
      .then(by(WatchWake))
      .expect(wakes.get(1) == 1 and marked.get(1) and banto == "working" and watcher == "off")
      .then(by(BantoRead))
      .then(by(BantoStop))
      .expect(watcher == "poll" and Due == Set() and Safety)

  // an SDK banto: the tick marks a reason only when the host took the input (a closed host leaves no mark)
  run sdkTickMarksAfterPostTest =
    initWith("sdk")
      .then(by(Raise("stale")))
      .then(by(SdkTick))
      .expect((rmark.get("stale") iff rgiven.get("stale") == 1) and (rmark.get("stale") iff banto == "working"))
}

// every state with one message, the bounded property (two messages took three minutes; the inductive check has them)
module WakeAll {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false).*
}

// broken variants: each must break its property
module WakeNoUnreadMark {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1,
    NO_UNREAD_MARK = true, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false).*
}

module WakeMarkBeforePost {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = true, SDK_SKIPS_HELD = false, NO_REWAKE = false).*
}

module WakeSdkSkipsHeld {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = true, NO_REWAKE = false).*
}

// WakeAll with no rewake
module WakeNoRewake {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = true).*
}
