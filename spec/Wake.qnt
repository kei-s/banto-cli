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
// | Raise(x) | a time-based reason becomes due: deliver::stale_wake, heldpr::wake (HOLDS = 0), queue::wake_scan (the free |
// |   | slot); the kick (meta banto_kick) |
// | Answer(a) | ask::transition (the user answers in ui); deliver::wake_ask for an SDK banto (deliver::wake_asks: |
// |   | nothing while the banto has the usage-limit mark, alarm::is_limited) |
// | Minute(a) | time passes: askrelay::rewake_due (3 min after the answer, then every 10 min) |
// | WatchSee | hook.rs Watch::check: wake::due with Surface::Terminal, then the settle |
// | WatchWake | hook.rs Watch::check after the settle: wake::due again, wake::mark of each reason, exit 2; a backlog |
// |   | hold in that read is only read here (bw "read"): its mark and its exit 2 are the steps below |
// | WatchBMark | hook.rs Watch::check: the backlog hold's write: inside it, ask::banto_is_sdk and |
// |   | backlog::mark_woken read again (still a terminal banto; the hold still released and not woken for) and mark it |
// | WatchBExit | hook.rs Watch::check: exit 2 with the backlog lines of the holds it marked |
// | WatchBDie | the watcher dies between its mark of the hold and its exit 2 (a new watcher's take_watch_lock |
// |   | stops it); the new watcher reads (a death before the mark is left out: the new watcher reads the hold again) |
// | SdkIdle | sdk::after_idle: message::banto_wakers, deliver::redeliver -> sdk::deliver; the mark is the sent delivery |
// | SdkAskWake(a) | sdk::after_idle: deliver::wake_asks (ask::to_wake: once per conversation, woke_session, and at |
// |   | most limits::ASK_WAKES_MAX times over all, asks.wakes; nothing while the banto has the usage-limit mark) |
// | SdkTick | sdk tick: wake::due with Surface::Sdk, the delivery lock, wake::again, the input, wake::mark after Posted; |
// |   | for the backlog hold the mark is the step TickBMark (bt "posted": the tick still holds the lock) |
// | TickBMark | sdk::tick_wake after Posted: wake::mark -> backlog::mark_woken (reads the hold again in the write) |
// | TickBDie | the tick ends after Posted and before its mark (killed, or the write busy: write_quiet(...)? fails) |
// | BMove | the banto moves from the terminal to the Agent SDK (its SDK conversation is registered; MOVE_TO_SDK) |
// |   | (sdk::tick_wake: nothing and no mark while the banto has the usage-limit mark, alarm::is_limited); the free |
// |   | slot last (sdk::queue_wake: the same hold) |
// | BantoRead | the banto's bnt inbox (its messages read) and its post answer of an answered ask (ask::Relayed); its |
// |   | bnt reopen of a held job it was woken for |
// | BantoAnswer(a) | the banto's post answer to the question of an answered ask it has not read (ask::Relayed::Answered); |
// |   | message::post_answer refuses it while ask::unread_answer_on finds the ask |
// | BantoStop | askrelay::stop (the banto's Stop check): blocks once for unrelayed asks no earlier block named; |
// |   | nextcheck::stop: blocks a reply with an unrecorded next step, not in a stop_hook_active continuation; |
// |   | hook::limited::clear removes the usage-limit mark |
// | BantoPromise, BantoRecord | the banto writes a next step in its reply with no q<N>, B<N> or job name (NEXTS |
// |   | times in a run); it records it (bnt queue add, bnt backlog add) and writes the ID, or removes the item |
// | BantoTurn | a turn the banto starts by itself (the user types; UserPromptSubmit: hook::limited::clear) |
// | BantoDie | the banto's conversation ends |
// | BantoLimit, BantoResume | the banto stops at its usage limit (bnt hook stop-failure, |
// |   | hook::limited::record writes the mark) and goes on later (Claude Code's continue or a person); after another |
// |   | API error the mark holds nothing (alarm::holds), so that stop is left out |
// | BantoNew | a new conversation of the banto starts (handoff::is_banto_session gives the new session) |
// | HostQueue | an input reaches the SDK host while the banto works (the user's POST /input, a POST /run result, a |
// |   | post of bnt that raced the start of the turn): host.ts input / runCommand push it to the outbox |
// | HostPassQueued | host.ts prompts(): the host passes its queued input while idle, not while it holds its queue |
// |   | after a turn that ended on the usage limit (limitHold; set at the result of a turn whose top-level assistant |
// |   | message had error rate_limit, released by a new POST /input, a finished POST /run or a result without error) |
// | Hold, PrChange, PrMerge | flowcmd finish hold of a job with auto-merge; what heldpr::refresh reads of its PR |
// | CloseMerged | heldpr::refresh -> lifecycle::reopen_launch: bnt reopens a held job whose PR merged by itself |
// | Alarm(a) | a status read (the UI reads it every few seconds) shows the alarm of an answered ask that is not relayed |
// |   | while the banto is gone or limited, or after its rewakes are used up (alarm::collect; banto-down, answer-wait) |
// | AlarmUp, AlarmClear | an alarm that wakes the banto (alarm::wakes, alarm::WAKE_KINDS) appears or goes away: sdk-lost, |
// |   | verify-stuck, space-low, ledger-check, agent-blocked, agent-limited, and agent-dead (alarm::agent_dead: a lead, |
// |   | or a worker or reviewer that owes a report, whose agent died while its terminal stayed live; terms.status dead, |
// |   | stored by the watcher from hc's foreground line, a wait, next or a delivery) |
// |   | with ALARM_CAP > 0 the alarm is agent-limited of one agent: AlarmUp is a new failed turn (hook::limited::record), |
// |   | also while the last failure stands, and AlarmClear is its next normal turn (hook::limited::clear) |
// | AlarmDrop | wake::due drops the mark (meta alarm_woken) of an alarm that is gone; with ALARM_CAP > 0 only once its |
// |   | wake is older than limits::FAILED_TURN_WAKE_WINDOW_MS |
// | AlarmFree | time passes: the oldest wake of the agent leaves the window, which frees a place (alarm::wake counts the |
// |   | entries of alarm_woken again; the timed re-read of the watcher and the tick look without a ledger change) |
// | BHold, BUnhold | bnt backlog hold / unhold of an open item (backlog::set_hold; unhold only before the release) |
// | BJobEnd(o) | the hold's after: job ends with outcome o, success or failure (finish done with failure or abort, or |
// |   | a cancelled q<ID>, is "failure"): queue::check_spec with queue::AfterRule::Ended puts it in done or ended |
// | BRelease | the hold's after: jobs ended with any outcome (queue::AfterRule::Ended) and its until: time came; |
// |   | wake::due writes the release once (backlog::note_released, record_released) and gives the reason "backlog" |
// |   | (backlog::wake, whose text says how each after: job ended; the tick after the alarm); its mark is |
// |   | backlog::mark_woken |
// | QHold, QUnhold | bnt queue hold (or queue add --after) / unhold of a queued item with an after: name (queue::set_hold; |
// |   | a new hold after the wake for the last one is bnt queue unhold, then bnt queue hold: one step) |
// | QJobEnd(o) | the hold's after: job ends with outcome o: queue::check_spec with queue::AfterRule::Success puts it in |
// |   | done or ended |
// | QStart | the banto starts the item (bnt start --from-queue after the free-slot wake): only when the hold counts as |
// |   | none (HoldCheck::released: every after: job done with success) |
// |   | The reason "qend" (queue::end_wake, HoldCheck::after_failed): a held item whose after: job ended without |
// |   | success and the hold not woken for; the watcher and the tick (after the backlog hold) give it, and its mark |
// |   | is queue::mark_end_woken (events queue-hold-ended-woken, keyed by the hold's seq) |
//
// What the model leaves out (also in the decision record):
// - The watcher's exit 2 reaches the banto: the watcher ends only with its banto's conversation. The watcher marks
//   before its exit, so a watcher killed alone between them would leave a mark with no wake (stage 20b3, 6). The
//   backlog hold has that death (WatchBDie, and a new watcher at BantoStop): its read, its mark and its exit 2 are
//   steps of their own (bw), and so are the tick's post and mark (bt; docs/decisions/20261209-wake-backlog-spec.md).
//   With the hold among the reasons, the others are marked and counted at the read (WatchWake) and woken at the one
//   exit 2 after the backlog's write; a watcher death there is modeled only for the backlog hold.
// - The banto moves between its surfaces only in the instances with MOVE_TO_SDK, only from the terminal to the SDK,
//   once (BMove). The move back (a tick that posted and has not marked while a watcher reads) is left out: like
//   TickBDie it can wake the banto twice for one hold. A new hold (BHold) waits until no path is in flight for the
//   last one (the code's re-read compares the hold's seq, so a path in flight never marks the new hold).
// - A reason's payload (which messages) is one flag per reason; the order of the wake text is not modeled. The
//   watcher's rule that the free slot waits for the next read after a rewake is left out.
// - The kick (after /clear) is a reason only the watcher gives; it is raised once.
// - The free slot (queue::wake_scan) is a time-based reason like the stale notice (the tick gives it last). With the
//   stale notice and the held PR it made the state too large for the explicit search, so the instances that search
//   every state have it alone (WakeFreeSlot); the inductive check (WakeBase) has all three.
// - The held PR (HOLDS > 0): one job, one PR; its reasons are "trouble" (any change but the merge: behind, a failed
//   check, auto-merge off, unreadable) and "merged".
// - The alarm of an unrelayed ask is one step, Alarm(a), with no kind (banto-down and answer-wait are one alarm here),
//   and once shown it stays until the ask is relayed: the model does not take it away when the banto works again.
//   The other alarms of status (agent-blocked) are not in this model.
// - The usage-limit mark (lmark) holds every wake of an SDK banto: the ask wakes, the tick's reasons and the free slot
//   (and its messages, which Mail models; docs/decisions/20261205-hold-wakes-while-limited.md,
//   docs/decisions/20261205-tick-wakes-hold-while-limited.md).
// - The SDK host's own queue (docs/decisions/20261205-sdk-host-hold-after-limit.md) is one flag (hq): an input came
//   during a turn and waits; at most QUEUED of them in a run. Its limit hold (hlim) is set when the banto stops on its
//   limit on the SDK path and goes when the banto goes on (BantoResume: a person types, the host releases at the new
//   POST /input, or Claude Code goes on, a result without error). A post of bnt to a host that holds while the mark is
//   missing (sdk::pass_text with limit_hold) is left out: the model always writes the mark, and bnt posts nothing
//   while it is there.
// - The alarms that wake the banto (alarm::wakes; docs/decisions/20261204-wake-banto-on-alarm.md) are one alarm, one
//   kind and subject, that may appear ALARMS times. Every kind wakes and marks the same way (agent-dead too,
//   docs/decisions/20261208-detect-dead-agent.md), so one alarm stands for each of them; the quiet death that raises
//   agent-dead, and the wait that must see it, are in spec/Mail.qnt (PartyDie). Its mark is dropped only at a read of the wake check that sees it
//   gone (AlarmDrop), so an alarm that goes away and comes back with no read between is one episode: it does not wake
//   again.
// - agent-limited (ALARM_CAP > 0; docs/decisions/20261226-rewake-on-repeated-error.md) wakes once for each failed turn
//   and at most ALARM_CAP times in a window. The time is abstract: a step frees the place of the oldest wake
//   (AlarmFree). It is one agent: the entries of alarm_woken are counted per agent, so agents do not share a place.
// - The backlog hold (BHOLDS > 0) is one item; a new hold replaces the last one (its own release and wake). The jobs
//   it waits for are one job, whose end is one step (BJobEnd); a hold with only until: is a job that ends with
//   success. The time is in BRelease, which the wake check owes once the job ended (it is a read of wake::due).
// - The queue hold whose after: job ended without success (QHOLDS > 0) is one item and one job, like the backlog hold.
//   Its mark is written at the watcher's read (WatchWake) and after the tick's Posted, as the alarm's: the watcher's
//   death between its mark and its exit 2 is modeled only for the backlog hold (queue::mark_end_woken reads the hold
//   again inside the write, as backlog::mark_woken does).
// - The next-steps check (nextcheck::stop) is one flag, unrec: the reply has an item with no live row. Any Stop block
//   of the turn (askrelay's too) makes the next Stop a continuation (stopActive, Claude Code's stop_hook_active), and
//   the check does not block there. A turn that ends on the usage limit or with the conversation is not a Stop.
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
  // the bound of UnrelayedIsAlarmedWithinK (steps); -1 turns the clock off
  const K_ALARM: int
  // the time-based reasons of this instance, of "stale", "held" and "free" (the free slot)
  const TIMED: Set[str]
  // how many times the banto may stop at its usage limit
  const LIMITS: int
  // how many new conversations of the banto may start after one ended
  const GENS: int
  // limits::ASK_WAKES_MAX: the most wakes for one answered ask over all conversations (AskWakesBounded)
  const ASK_WAKES_MAX: int
  // how many times the one held job may be held (0: "held" is a reason raised once, as the other time-based ones)
  const HOLDS: int
  // limits::HELD_PR_WAKES_MAX
  const HELD_MAX: int

  // Broken variants
  // the watcher does not mark the unread messages it woke for (each later read wakes again)
  const NO_UNREAD_MARK: bool
  // the tick marks a reason before the host took the input
  const MARK_BEFORE_POST: bool
  // the tick skips the held PR reason
  const SDK_SKIPS_HELD: bool
  // no rewake for an answered ask
  const NO_REWAKE: bool
  // the Stop check never blocks for an unrelayed ask
  const NO_STOP_BLOCK: bool
  // the rewake judgment does not look whether the ask was relayed
  const RELAYED_REWAKE: bool
  // the held PR judgment does not look whether the job is still held, and a reopen keeps what was read
  const HELD_NO_LIVE_CHECK: bool
  // the tick writes the held PR mark also when the input was deferred (not Posted)
  const HELD_MARK_DEFERRED: bool
  // the held PR wake writes no mark (heldpr::mark_woken left out): a reason wakes the banto at every read while it is
  // there, up to HELD_MAX
  const HELD_NO_MARK: bool
  // a rewake names only the asks due for it, not every unrelayed one (askrelay::rewake names every one)
  const REWAKE_NAMES_DUE: bool
  // an unread answered ask wakes each new conversation once, with no bound over the conversations (ask::to_wake
  // stops at limits::ASK_WAKES_MAX, counted in asks.wakes)
  const ASK_WAKE_EACH_CONVERSATION: bool
  // the Stop check blocks at every Stop while an unrelayed ask is left, also for asks an earlier block named (the
  // code before docs/decisions/20261203-ask-stop-block-once.md)
  const STOP_EVERY_TURN: bool

  // a merged PR only wakes the banto, within HELD_PR_WAKES_MAX, and the job waits for its bnt reopen (heldpr::refresh
  // reopens the job itself with lifecycle::reopen_launch; only a reopen that refuses leaves the merge as a reason)
  const MERGE_WAKES_ONLY: bool

  // no alarm names an answered ask that waits on a banto that is gone, limited or past its rewakes (the code before
  // docs/decisions/20261204-declare-ask-alarm.md: alarm::answer_wait named only questions and finals, so an ask on a
  // declaration info the banto read had no alarm)
  const NO_UNRELAYED_ALARM: bool
  // the banto's post answer to a question does not look for an answered ask on it that the banto has not read (the
  // fixed code: message::post_answer refuses it while ask::unread_answer_on finds one)
  const ANSWER_BEFORE_RELAY: bool
  // how many times the alarm (one kind and subject of alarm::wakers) may appear (0: no alarm in this instance)
  const ALARMS: int
  // the bound of AlarmWokenWithinK (steps); -1 turns the clock off
  const K_AWAKE: int
  // the alarm wake writes no mark (the alarm woken meta left out): the alarm wakes the banto at every read while it
  // stays
  const NO_ALARM_MARK: bool
  // the tick never gives the alarm (only the terminal watcher does)
  const SDK_SKIPS_ALARM: bool
  // the most wakes for the failed turns of one agent in a window (limits::FAILED_TURN_WAKES_MAX); 0: the alarm is of
  // another kind, which wakes once while it stays
  const ALARM_CAP: int
  // the broken variant of the wake for each failed turn: "none"; "no-time" (the mark does not name the failure, and it
  // goes when the alarm is gone: the code before docs/decisions/20261226-rewake-on-repeated-error.md); "no-cap" (the
  // wakes are not counted); "drop-count" (the count goes with the mark of an alarm that is gone); "drop-standing" (the
  // mark goes with the window also while its failure stands)
  const ALARM_FAULT: str
  // the ask wakes and the free-slot wake do not read the banto's usage-limit mark (the code before
  // docs/decisions/20261205-hold-wakes-while-limited.md): the idle SDK host of a limited banto takes them
  const WAKE_WHILE_LIMITED: bool
  // a normal turn of the banto does not remove its usage-limit mark (hook::limited::clear left out)
  const LIMIT_MARK_STAYS: bool
  // the tick's reasons (rewake, stale, held PR, alarm) do not read the banto's usage-limit mark; only the free slot
  // does (the code before docs/decisions/20261205-tick-wakes-hold-while-limited.md)
  const TICK_WHILE_LIMITED: bool
  // how many inputs may reach the SDK host while the banto works (HostQueue; 0: none in this instance)
  const QUEUED: int
  // the host passes its queued input also after a turn that ended on the usage limit (the code before
  // docs/decisions/20261205-sdk-host-hold-after-limit.md)
  const HOST_PASS_WHILE_LIMITED: bool
  // the host's limit hold is never released (BantoResume leaves it)
  const HOST_HOLD_STAYS: bool
  // the replies with an unrecorded next step in a run (0: the next-steps check is not explored)
  const NEXTS: int
  // broken: the Stop has no next-steps check
  const NEXT_NO_CHECK: bool
  // broken: the next-steps check blocks in a continuation too (it does not read stop_hook_active)
  const NEXT_EVERY_STOP: bool
  // how many times the backlog item may be held in a run (0: no backlog hold in this instance)
  const BHOLDS: int
  // broken: the wake for a released backlog hold writes no mark
  const BACKLOG_NO_MARK: bool
  // broken: a backlog hold wakes the banto before its release
  const BACKLOG_EARLY: bool
  // the bound of BacklogEndedWokenWithinK (steps); -1 turns the clock off
  const K_BACK: int
  // broken: a backlog hold is released only when its after: job ended with success (the code before
  // docs/decisions/20261209-backlog-wake-after-failed-job.md: a failed job kept the hold forever)
  const BACKLOG_SUCCESS_ONLY: bool
  // broken: a backlog hold wakes the banto after bnt backlog unhold (an unheld hold that is still due)
  const BACKLOG_AFTER_UNHOLD: bool
  // the banto may move once from the terminal to the Agent SDK (BMove), so the watcher and the tick both work on a hold
  const MOVE_TO_SDK: bool
  // broken: the watcher's backlog write marks what its read found, with no read again inside the write
  const BACKLOG_NO_REREAD: bool
  // broken: the watcher's backlog write reads again only whether the hold is woken for, not whether the banto is
  // still a terminal one
  const BACKLOG_REREAD_WOKEN_ONLY: bool
  // broken: the watcher writes the backlog mark at its first read, before the settle (then its second read finds the
  // hold not due and gives no wake)
  const BACKLOG_MARK_AT_SEE: bool
  // how many times the queued item may be held with an after: name in a run (0: no queue hold in this instance)
  const QHOLDS: int
  // the bound of QueueEndWokenWithinK (steps); -1 turns the clock off
  const K_QEND: int
  // broken: nothing wakes the banto for a queue hold whose after: job ended without success (the code before
  // docs/decisions/20261210-queue-hold-wake-after-failed-job.md: the item waited forever and nobody was told)
  const QEND_NO_WAKE: bool
  // broken: the wake for such a hold writes no mark (each read wakes again)
  const QEND_NO_MARK: bool
  // broken: a queue hold counts as none once its after: job ended with any outcome (queue::AfterRule::Ended), so the
  // item starts after a failed job
  const QEND_START_ANY: bool

  // "term" or "sdk", chosen at init
  var surf: str
  // the backlog item's hold: "none", "held", "released" (the release is in events) or "off" (unheld)
  var bstate: str
  // the woken mark of the current hold; the holds so far; the wakes given for the current hold (up to 2); a wake given
  // while the hold was not released (history)
  var bmark: bool
  var bholds: int
  var bgiven: int
  var bbad: bool
  // the after: job of the current hold: "none" (no hold yet), "running", "success" or "failure"; history: the steps
  // the hold has been owed a wake (its job ended, not woken for) while the banto can work
  var bjob: str
  var bAge: int
  // the watcher's backlog wake in flight: "none", "read" (its read after the settle found the hold due), "readw" (the
  // same, with other reasons to give in the same exit 2), "marked" (it wrote the mark; its exit 2 is still to come)
  var bw: str
  // the tick's backlog wake in flight: "none" or "posted" (the host took the input; the mark is still to come)
  var bt: str
  // a death fell in a window of this hold: "none", "dup" (a tick ended after its post and before its mark; the next
  // tick wakes again) or "lost" (the watcher or its conversation ended after the mark and before the exit 2)
  var bwin: str
  // the queued item's after: hold: "none", "held", "off" (unheld) or "started"; its after: job ("none", "running",
  // "success", "failure"); the woken mark of the current hold; the holds so far; the wakes given for the current hold
  // (up to 2); history: the item started while its after: job had not ended with success; the steps the hold has been
  // owed a wake while the banto can work
  var qstate: str
  var qjob: str
  var qmark: bool
  var qholds: int
  var qgiven: int
  var qbad: bool
  var qAge: int
  // the banto: "idle", "working", "limited" (at its usage limit) or "gone"
  var banto: str
  // a wake given to the banto that it has not acted on (exit 2 or a Posted input)
  var woke: bool
  // the messages: "none", "unread", "read"; the mark (a sent delivery); how many wakes named it
  var msg: int -> str
  var marked: int -> bool
  var wakes: int -> int
  // the time-based reasons (TIMED) and the kick: raised and marked
  var raised: str -> bool
  var rmark: str -> bool
  var rgiven: str -> int
  // the asks: "none", "answered", "relayed"; the rewakes marked and given; a rewake is due by time
  var ask: int -> str
  var rw: int -> int
  var rwGiven: int -> int
  var rwDue: int -> bool
  // the asks a Stop block named (meta ask_stop_named:<ask>)
  var stopNamed: int -> bool
  // the watcher: "off" (not running), "poll", "settle"
  var watcher: str
  var misses: int
  var deaths: int
  // steps an answered ask has been unrelayed with the banto able to work
  var askAge: int -> int
  // the status showed the alarm of the ask; steps an ask has had a cause for the alarm (alarmCause) and none shown
  var alarmShown: int -> bool
  var alarmAge: int -> int
  // the usage limits so far; the new conversations so far
  var limits: int
  var gen: int
  // the ask wakes: woken in this conversation (woke_session); wakes over all conversations
  var askWoke: int -> bool
  var askWakes: int -> int
  // history: the banto answered a question whose ask had an answer it never read; a rewake did not name every
  // unrelayed ask
  var lostAnswer: bool
  var unnamed: bool
  // history: a Stop block named no ask that an earlier block had not named
  var stopAgain: bool
  // the held job: "none", "held", "open" (reopened: its lead takes it on); how many holds; what the reader read of its
  // PR in this hold; the marks, the wakes and the wakes given in this hold; history: a held wake for no live hold
  var hold: str
  var holds: int
  var prTrouble: bool
  var prMerged: bool
  var hwoken: str -> bool
  var hwakes: int
  var hgiven: str -> int
  // history: per reason, how many times in this hold it went away after a wake for it
  var hcleared: str -> int
  var hdead: bool
  // the alarm: whether it is up now; its mark in the ledger (meta alarm_woken); the wakes given for it since its mark
  // was last dropped; how many times it appeared; history: the steps it has been due while the banto can work
  var alm: bool
  var amark: bool
  var agiven: int
  var aups: int
  var aAge: int
  // with ALARM_CAP > 0: the wakes in the window that the ledger counts (entries of alarm_woken); history: the wakes
  // given in the window. In that case amark and agiven are of the last failure
  var acnt: int
  var awin: int
  // the banto's usage-limit mark (meta agent_limited:banto): written when its turn ends on the limit, removed by its
  // next normal turn; history: a wake was given to the SDK banto while the mark was there
  var lmark: bool
  var wokeLimited: bool
  // the SDK host: it holds an input that came during a turn (hq); the inputs queued so far; its limit hold after a turn
  // that ended on the usage limit (hlim); history: it passed a queued input while the banto was on its limit
  var hq: bool
  var queues: int
  var hlim: bool
  var passedLimited: bool
  // the next steps: the banto's reply lists an item with no live row (unrec); a Stop of this turn blocked, so the next
  // Stop is a continuation (stopActive); the next-steps check blocked in this turn (nextBlocked); the replies with an
  // unrecorded item so far; history: a turn ended with an unrecorded item and no block in it; the check blocked twice
  // in one turn
  var unrec: bool
  var stopActive: bool
  var nextBlocked: bool
  var promises: int
  var endedUnrec: bool
  var nextAgain: bool

  pure val HR = Set("trouble", "merged")
  val Flags: Set[str] = TIMED.union(Set("kick"))
  val Reasons: Set[str] = Set("unread", "rewake", "kick").union(TIMED).union(if (ALARMS > 0) Set("alarm") else Set())
    .union(if (BHOLDS > 0) Set("backlog") else Set())
    .union(if (QHOLDS > 0) Set("qend") else Set())

  def alive: bool = banto != "gone"
  def able: bool = alive and banto != "limited"
  // the SDK host takes inputs: an idle banto, or one stopped on its limit (the host reports idle after the failed turn)
  def sdkIdle: bool = surf == "sdk" and (banto == "idle" or banto == "limited")
  // the usage-limit mark holds the ask wakes and the free-slot wake (deliver::wake_asks, sdk::queue_wake)
  def limitHolds: bool = lmark and not(WAKE_WHILE_LIMITED)
  // the usage-limit mark holds the tick's reasons (sdk::tick_wake)
  def tickHolds: bool = limitHolds and not(TICK_WHILE_LIMITED)
  // the tick runs while the SDK host is idle (also after a turn that ended on the limit)
  def tickOn: bool = sdkIdle
  def wakers: Set[int] = M.filter(m => msg.get(m) == "unread" and not(marked.get(m)))
  def unrelayed: Set[int] = A.filter(a => ask.get(a) == "answered")
  // an answered ask waits on a banto that is gone or limited, or it is past its rewakes
  def alarmCause(a: int): bool = ask.get(a) == "answered" and (not(able) or rw.get(a) >= REWAKE_MAX)
  // the status read owes the alarm of the ask
  def alarmOwed(a: int): bool = alarmed(a) and not(alarmShown.get(a))
  def rewakeDue: Set[int] = A.filter(a =>
    (ask.get(a) == "answered" or (RELAYED_REWAKE and ask.get(a) == "relayed"))
    and rwDue.get(a) and rw.get(a) < REWAKE_MAX and not(NO_REWAKE))
  // the asks a rewake names
  def rewakeNames: Set[int] = if (REWAKE_NAMES_DUE) rewakeDue else unrelayed
  // a reason that is a flag raised once (not the held PR of the held job)
  def isFlag(x: str): bool = not(x == "held" and HOLDS > 0)
  def heldRead(r: str): bool = if (r == "merged") prMerged else prTrouble
  // the held PR reasons due (heldpr::wake): read, live, not woken for in this hold, under the cap
  def heldItems: Set[str] = HR.filter(r =>
    (hold == "held" or HELD_NO_LIVE_CHECK) and heldRead(r) and not(hwoken.get(r)) and hwakes < HELD_MAX)
  def timedDue(x: str): bool =
    Flags.contains(x) and (if (isFlag(x)) raised.get(x) and not(rmark.get(x)) else heldItems != Set())
  // the alarm is up and its mark is not in the ledger, and the agent is under its cap (alarm::wake)
  def alarmDue: bool = alm and not(amark) and (ALARM_CAP == 0 or acnt < ALARM_CAP or ALARM_FAULT == "no-cap")
  // the alarm is owed a wake: it is up, the banto was not woken for it, and the window has a free place
  def alarmWaits: bool = alm and agiven == 0 and (ALARM_CAP == 0 or awin < ALARM_CAP)
  // one more wake in the window (counted up to one past the cap)
  def plusWake(n: int): int = if (ALARM_CAP == 0) n else min(n + 1, ALARM_CAP + 1)
  // the backlog hold is released and not woken for (backlog::wake)
  def backlogDue: bool =
    (bstate == "released" or (BACKLOG_EARLY and bstate == "held") or (BACKLOG_AFTER_UNHOLD and bstate == "off"))
    and not(bmark)
  // the queue hold's after: job ended without success and it was not woken for (queue::end_wake)
  def qendDue: bool = qstate == "held" and qjob == "failure" and not(qmark) and not(QEND_NO_WAKE)
  // the queue hold is owed a wake: its after: job ended without success and the banto was not woken for it
  def qendOwed: bool = qstate == "held" and qjob == "failure" and qgiven == 0
  // the alarm is gone but its mark is still there: the next read of the wake check drops it (wake::due), when one
  // runs (the watcher of an idle terminal banto, the tick of an idle SDK host: wake::due reads before the mark)
  // With ALARM_CAP > 0 the mark stays until its wake left the window
  def alarmDropDue: bool = amark and
    (if (ALARM_CAP == 0 or ALARM_FAULT == "no-time" or ALARM_FAULT == "drop-count") not(alm)
     else awin == 0 and (not(alm) or ALARM_FAULT == "drop-standing")) and
    ((surf == "term" and watcher != "off") or tickOn)
  // the ask wake of a new conversation is due (to_wake)
  def askWakeDue(a: int): bool =
    GENS > 0 and ask.get(a) == "answered" and not(askWoke.get(a))
    and (askWakes.get(a) < ASK_WAKES_MAX or ASK_WAKE_EACH_CONVERSATION)

  // the reasons that are due in the ledger (the one judgment, wake::due's parts)
  val Due: Set[str] = Reasons.filter(x =>
    if (x == "unread") wakers != Set()
    else if (x == "rewake") rewakeDue != Set()
    else if (x == "alarm") alarmDue
    else if (x == "backlog") backlogDue
    else if (x == "qend") qendDue
    else timedDue(x))

  // what the watcher gives (Surface::Terminal: every due reason; it runs only for a terminal banto)
  val TermGives: Set[str] = Due
  // what the SDK path gives over its idles and ticks: unread at the idle, then the tick's order rewake, stale, held,
  // free (wake::due with Surface::Sdk, then queue_wake); never the kick
  val SdkGives: Set[str] = Due.filter(x => x != "kick" and not(SDK_SKIPS_HELD and x == "held")
    and not(SDK_SKIPS_ALARM and x == "alarm"))
  // the reason the next tick gives
  val tickPick: Set[str] = {
    val order = if (tickHolds) Set()
      else if (rewakeDue != Set()) Set("rewake")
      else if (timedDue("stale")) Set("stale")
      else if (timedDue("held") and not(SDK_SKIPS_HELD)) Set("held")
      else if (alarmDue and not(SDK_SKIPS_ALARM)) Set("alarm")
      else if (backlogDue) Set("backlog")
      else if (qendDue) Set("qend")
      else if (timedDue("free") and not(limitHolds)) Set("free")
      else Set()
    order
  }

  action keepAsk = all { ask' = ask, rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopNamed' = stopNamed }
  action keepMsg = all { msg' = msg, marked' = marked, wakes' = wakes }
  action keepReason = all { raised' = raised, rmark' = rmark, rgiven' = rgiven }
  action keepRest = all { misses' = misses, deaths' = deaths }
  action keepHost = all { hq' = hq, queues' = queues, hlim' = hlim, passedLimited' = passedLimited }
  action keepLim = all { lmark' = lmark, wokeLimited' = wokeLimited, keepHost }
  action keepLife = all { limits' = limits, gen' = gen, keepLim }
  action keepConv = all { askWoke' = askWoke, askWakes' = askWakes }
  action keepNext = all {
    unrec' = unrec, stopActive' = stopActive, nextBlocked' = nextBlocked, promises' = promises,
    endedUnrec' = endedUnrec, nextAgain' = nextAgain,
  }
  // a turn that ends without a Stop (the usage limit, the conversation ends): the next turn starts clean
  action endNext = all {
    unrec' = false, stopActive' = false, nextBlocked' = false, promises' = promises,
    endedUnrec' = endedUnrec, nextAgain' = nextAgain,
  }
  action keepHist = all { lostAnswer' = lostAnswer, unnamed' = unnamed, stopAgain' = stopAgain, keepNext }
  action keepPr = all { hold' = hold, holds' = holds, prTrouble' = prTrouble, prMerged' = prMerged }
  action keepHeld = all { keepPr, hwoken' = hwoken, hwakes' = hwakes, hgiven' = hgiven, hcleared' = hcleared, hdead' = hdead }
  action keepBack = all {
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob,
    bw' = bw, bt' = bt, bwin' = bwin,
  }
  action keepQend = all { qstate' = qstate, qjob' = qjob, qmark' = qmark, qholds' = qholds, qgiven' = qgiven, qbad' = qbad }
  action keepAlarmNoQ = all { alm' = alm, amark' = amark, agiven' = agiven, aups' = aups, acnt' = acnt, awin' = awin }
  // the alarm and the queue hold (the queue hold's wake is marked where the alarm's is)
  action keepAlarmOnly = all { keepAlarmNoQ, keepQend }
  // the alarm and the backlog hold
  action keepAlarm = all { keepAlarmOnly, keepBack }
  action keepNew = all { keepLife, keepConv, keepHist, keepHeld, keepAlarm }

  // the held PR reasons due now are marked (markIt) and given (given), heldpr::mark_woken
  action heldMark(markIt: bool, given: bool): bool = {
    val items = heldItems
    all {
      hwoken' = if (markIt and not(HELD_NO_MARK)) HR.mapBy(r => hwoken.get(r) or items.contains(r)) else hwoken,
      hwakes' = if (markIt and items != Set()) hwakes + 1 else hwakes,
      hgiven' = if (given) HR.mapBy(r => if (items.contains(r)) hgiven.get(r) + 1 else hgiven.get(r)) else hgiven,
      hcleared' = hcleared,
      hdead' = (hdead or (given and items != Set() and hold != "held")),
      keepPr,
    }
  }

  action Post(m: int): bool = all {
    msg.get(m) == "none",
    msg' = msg.set(m, "unread"),
    marked' = marked, wakes' = wakes,
    banto' = banto, woke' = woke, watcher' = watcher,
    keepAsk, keepReason, keepRest, keepNew,
  }

  action Raise(x: str): bool = all {
    not(raised.get(x)),
    isFlag(x),
    x != "kick" or surf == "term",
    raised' = raised.set(x, true),
    rmark' = rmark, rgiven' = rgiven,
    banto' = banto, woke' = woke, watcher' = watcher,
    keepMsg, keepAsk, keepRest, keepNew,
  }

  // the user answers; an SDK banto is woken at once (wake_ask, a Posted input) unless its usage-limit mark holds it; a
  // terminal banto is not
  action Answer(a: int): bool = {
    val wake = sdkIdle and not(limitHolds)
    all {
      ask.get(a) == "none",
      ask' = ask.set(a, "answered"),
      if (wake) all { banto' = "working", woke' = true }
      else all { banto' = banto, woke' = woke },
      // the wake counts for the bound over conversations (only the instances with conversations count it)
      askWoke' = if (wake and GENS > 0) askWoke.set(a, true) else askWoke,
      askWakes' = if (wake and GENS > 0) askWakes.set(a, askWakes.get(a) + 1) else askWakes,
      rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopNamed' = stopNamed,
      limits' = limits, gen' = gen, lmark' = lmark, wokeLimited' = (wokeLimited or (wake and lmark)), keepHost,
      watcher' = watcher, keepMsg, keepReason, keepRest, keepHist, keepHeld, keepAlarm,
    }
  }

  action Minute(a: int): bool = all {
    ask.get(a) == "answered",
    not(rwDue.get(a)),
    rw.get(a) < REWAKE_MAX,
    rwDue' = rwDue.set(a, true),
    ask' = ask, rw' = rw, rwGiven' = rwGiven, stopNamed' = stopNamed,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepReason, keepRest, keepNew,
  }

  // the watcher reads the reasons; when some are due it settles (WATCH_SETTLE_MS) before it reads them again. Its read
  // (wake::due) writes a backlog release that is due first (BRelease)
  action WatchSee: bool = all {
    surf == "term",
    watcher == "poll",
    not(releaseDue),
    TermGives != Set(),
    watcher' = "settle",
    bmark' = (bmark or (BACKLOG_MARK_AT_SEE and backlogDue)),
    bstate' = bstate, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bw' = bw, bt' = bt, bwin' = bwin,
    banto' = banto, woke' = woke, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist, keepHeld,
    keepAlarmOnly,
  }

  // wake: every reason still due is marked, then exit 2 wakes the banto and the watcher ends; a backlog hold due here
  // is only read (bw "read"), and its mark and its wake are WatchBMark and WatchBExit
  action WatchWake: bool = all {
    surf == "term",
    watcher == "settle",
    not(releaseDue),
    val give = TermGives
    val others = give.exclude(Set("backlog"))
    all {
      watcher' = if (give == Set()) "poll" else "off",
      // with the backlog hold among them the one exit 2 comes after its mark (WatchBMark, WatchBExit)
      banto' = if (others == Set() or give.contains("backlog")) banto else "working",
      woke' = (woke or (others != Set() and not(give.contains("backlog")))),
      marked' = if (give.contains("unread") and not(NO_UNREAD_MARK)) M.mapBy(m => marked.get(m) or wakers.contains(m)) else marked,
      wakes' = if (give.contains("unread")) M.mapBy(m => if (wakers.contains(m)) wakes.get(m) + 1 else wakes.get(m)) else wakes,
      rmark' = Flags.mapBy(x => rmark.get(x) or (give.contains(x) and isFlag(x))),
      rgiven' = Flags.mapBy(x => if (give.contains(x) and isFlag(x)) rgiven.get(x) + 1 else rgiven.get(x)),
      rw' = if (give.contains("rewake")) A.mapBy(a => if (rewakeDue.contains(a)) rw.get(a) + 1 else rw.get(a)) else rw,
      rwGiven' = if (give.contains("rewake")) A.mapBy(a => if (rewakeDue.contains(a)) rwGiven.get(a) + 1 else rwGiven.get(a)) else rwGiven,
      rwDue' = if (give.contains("rewake")) A.mapBy(a => if (rewakeDue.contains(a)) false else rwDue.get(a)) else rwDue,
      unnamed' = (unnamed or (give.contains("rewake") and not(unrelayed.subseteq(rewakeNames)))),
      heldMark(give.contains("held") and HOLDS > 0, give.contains("held") and HOLDS > 0),
      amark' = (amark or (give.contains("alarm") and not(NO_ALARM_MARK))),
      agiven' = if (give.contains("alarm")) min(agiven + 1, 2) else agiven,
      acnt' = if (give.contains("alarm")) plusWake(acnt) else acnt,
      awin' = if (give.contains("alarm")) plusWake(awin) else awin,
      bw' = if (not(give.contains("backlog"))) bw else if (others == Set()) "read" else "readw",
      qmark' = (qmark or (give.contains("qend") and not(QEND_NO_MARK))),
      qgiven' = if (give.contains("qend")) min(qgiven + 1, 2) else qgiven,
    },
    qstate' = qstate, qjob' = qjob, qholds' = qholds, qbad' = qbad,
    alm' = alm, aups' = aups, bstate' = bstate, bholds' = bholds, bjob' = bjob,
    bmark' = bmark, bgiven' = bgiven, bbad' = bbad, bt' = bt, bwin' = bwin,
    msg' = msg, raised' = raised, ask' = ask, stopNamed' = stopNamed, keepRest, keepLife, keepConv,
    lostAnswer' = lostAnswer, stopAgain' = stopAgain, keepNext,
  }

  // the SDK banto's idle: its unread wakers are delivered (Posted, then the sent mark) or the host closed (nothing)
  action SdkIdle: bool = all {
    surf == "sdk",
    banto == "idle",
    // delivery holds the messages to a banto with the usage-limit mark (Mail)
    not(lmark),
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
    msg' = msg, watcher' = watcher, keepAsk, keepReason, keepNew,
  }

  // the SDK banto's idle with no message passed (none, or held by the usage-limit mark): an answered ask not woken for
  // in this conversation wakes it (the input names every unrelayed ask, answered_open), unless the mark holds it
  action SdkAskWake(a: int): bool = all {
    sdkIdle,
    not(limitHolds),
    wakers == Set() or lmark,
    askWakeDue(a),
    banto' = "working",
    woke' = true,
    askWoke' = askWoke.set(a, true),
    askWakes' = askWakes.set(a, askWakes.get(a) + 1),
    limits' = limits, gen' = gen, lmark' = lmark, wokeLimited' = (wokeLimited or lmark), keepHost,
    watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepHist, keepHeld, keepAlarm,
  }

  // one tick: the first due reason in the tick's order, read again inside the lock, given as one input. A tick that
  // posted the backlog hold holds the lock until its mark (TickBMark), so no tick runs meanwhile
  action SdkTick: bool = all {
    tickOn,
    not(releaseDue),
    bt == "none",
    tickPick != Set(),
    nondet x = tickPick.oneOf()
    nondet posted = Set(false, true).oneOf()
    val markIt = posted or MARK_BEFORE_POST or (x == "held" and HELD_MARK_DEFERRED)
    all {
      posted or deaths < DEATHS,
      banto' = if (posted) "working" else banto,
      woke' = (woke or posted),
      rmark' = if (Flags.contains(x) and isFlag(x) and markIt) rmark.set(x, true) else rmark,
      rgiven' = if (Flags.contains(x) and isFlag(x) and posted) rgiven.set(x, rgiven.get(x) + 1) else rgiven,
      amark' = (amark or (x == "alarm" and markIt and not(NO_ALARM_MARK))),
      agiven' = if (x == "alarm" and posted) min(agiven + 1, 2) else agiven,
      acnt' = if (x == "alarm" and markIt) plusWake(acnt) else acnt,
      awin' = if (x == "alarm" and posted) plusWake(awin) else awin,
      bt' = if (x == "backlog" and posted) "posted" else bt,
      bgiven' = if (x == "backlog" and posted) min(bgiven + 1, 2) else bgiven,
      bbad' = (bbad or (x == "backlog" and posted and bstate != "released")),
      qmark' = (qmark or (x == "qend" and markIt and not(QEND_NO_MARK))),
      qgiven' = if (x == "qend" and posted) min(qgiven + 1, 2) else qgiven,
      rw' = if (x == "rewake" and markIt) A.mapBy(a => if (rewakeDue.contains(a)) rw.get(a) + 1 else rw.get(a)) else rw,
      rwGiven' = if (x == "rewake" and posted) A.mapBy(a => if (rewakeDue.contains(a)) rwGiven.get(a) + 1 else rwGiven.get(a)) else rwGiven,
      rwDue' = if (x == "rewake" and markIt) A.mapBy(a => if (rewakeDue.contains(a)) false else rwDue.get(a)) else rwDue,
      unnamed' = (unnamed or (x == "rewake" and posted and not(unrelayed.subseteq(rewakeNames)))),
      heldMark(x == "held" and not(isFlag(x)) and markIt, x == "held" and not(isFlag(x)) and posted),
      deaths' = if (posted) deaths else deaths + 1,
      misses' = misses,
      wokeLimited' = (wokeLimited or (posted and lmark)),
    },
    limits' = limits, gen' = gen, lmark' = lmark, keepHost,
    raised' = raised, ask' = ask, stopNamed' = stopNamed, watcher' = watcher, keepMsg, keepConv,
    lostAnswer' = lostAnswer, stopAgain' = stopAgain, alm' = alm, aups' = aups, bstate' = bstate, bholds' = bholds, bjob' = bjob,
    bmark' = bmark, bw' = bw, bwin' = bwin, keepNext,
    qstate' = qstate, qjob' = qjob, qholds' = qholds, qbad' = qbad,
  }

  // the watcher's write of the backlog mark: inside it, it reads again that the banto is still a terminal one and the
  // hold is still released and not woken for, and marks it; else it marks nothing and gives its exit 2 for the other
  // reasons, or, with nothing else to give, goes on reading (an idle terminal banto)
  action WatchBMark: bool = {
    val ok = if (BACKLOG_NO_REREAD) true
      else if (BACKLOG_REREAD_WOKEN_ONLY) backlogDue
      else backlogDue and surf == "term"
    val exitOthers = not(ok) and bw == "readw"
    all {
      bw.in(Set("read", "readw")),
      bw' = if (ok) "marked" else "none",
      bmark' = (bmark or (ok and not(BACKLOG_NO_MARK))),
      watcher' = if (not(ok) and bw == "read" and surf == "term" and banto == "idle") "poll" else watcher,
      banto' = if (exitOthers) "working" else banto,
      woke' = (woke or exitOthers),
      bstate' = bstate, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bt' = bt, bwin' = bwin,
      keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist, keepHeld, keepAlarmOnly,
    }
  }

  // the watcher's exit 2 with the backlog hold it marked: the banto works
  action WatchBExit: bool = all {
    bw == "marked",
    bw' = "none",
    bgiven' = min(bgiven + 1, 2),
    bbad' = (bbad or bstate != "released"),
    banto' = "working",
    woke' = true,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bjob' = bjob, bt' = bt, bwin' = bwin,
    watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist, keepHeld, keepAlarmOnly,
  }

  // the watcher dies between its backlog mark and its exit 2 (a new watcher's take_watch_lock stopped it): the wake
  // is lost, and the new watcher reads. A death before the mark is left out: the new watcher reads the hold again
  action WatchBDie: bool = all {
    bw == "marked",
    deaths < DEATHS,
    deaths' = deaths + 1,
    bw' = "none",
    bwin' = "lost",
    watcher' = if (surf == "term") "poll" else "off",
    misses' = misses,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bt' = bt,
    banto' = banto, woke' = woke, keepMsg, keepAsk, keepReason, keepLife, keepConv, keepHist, keepHeld, keepAlarmOnly,
  }

  // the tick's mark after Posted (backlog::mark_woken reads the hold again in the write: it is still released and not
  // woken for, since no other path marks it while the tick holds the lock)
  action TickBMark: bool = all {
    bt == "posted",
    bt' = "none",
    bmark' = (bmark or not(BACKLOG_NO_MARK)),
    bstate' = bstate, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bw' = bw, bwin' = bwin,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepAlarmOnly,
  }

  // the tick ends after Posted and before its mark: the next tick wakes the banto again for the same hold
  action TickBDie: bool = all {
    bt == "posted",
    deaths < DEATHS,
    deaths' = deaths + 1,
    bt' = "none",
    bwin' = "dup",
    misses' = misses,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bw' = bw,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepLife, keepConv, keepHist,
    keepHeld, keepAlarmOnly,
  }

  // the banto moves from the terminal to the Agent SDK (MOVE_TO_SDK, once): its watcher stops reading. A watcher that
  // read the backlog hold goes on to its write; one that marked it gives its exit 2 to the conversation that ended
  action BMove: bool = all {
    MOVE_TO_SDK,
    surf == "term",
    banto.in(Set("idle", "working")),
    not(lmark),
    not(raised.get("kick")) or rmark.get("kick"),
    surf' = "sdk",
    watcher' = "off",
    bw' = if (bw == "marked") "none" else bw,
    bwin' = if (bw == "marked") "lost" else bwin,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bt' = bt,
    alarmShown' = alarmShown,
    banto' = banto, woke' = woke, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist, keepHeld,
    keepAlarmOnly,
  }

  // the banto works: it reads its messages, relays the answered asks and reopens the held job it was woken for, or, up
  // to MISS times in a run, ends the work without doing so (a turn spent on something else)
  action BantoRead: bool = all {
    banto == "working",
    M.exists(m => msg.get(m) == "unread") or unrelayed != Set() or woke,
    nondet act = Set(false, true).oneOf()
    val reopen = act and hold == "held" and HR.exists(r => hgiven.get(r) >= 1)
    all {
      act or misses < MISS,
      misses' = if (act) misses else misses + 1,
      ask' = if (act) A.mapBy(a => if (ask.get(a) == "answered") "relayed" else ask.get(a)) else ask,
      msg' = if (act) M.mapBy(m => if (msg.get(m) == "unread") "read" else msg.get(m)) else msg,
      hold' = if (reopen) "open" else hold,
      // the reader keeps only held jobs (heldpr::store)
      prTrouble' = (prTrouble and not(reopen and not(HELD_NO_LIVE_CHECK))),
      prMerged' = (prMerged and not(reopen and not(HELD_NO_LIVE_CHECK))),
    },
    woke' = false,
    marked' = marked, wakes' = wakes, banto' = banto, watcher' = watcher,
    rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopNamed' = stopNamed, deaths' = deaths, keepReason,
    keepLife, keepConv, keepHist,
    holds' = holds, hwoken' = hwoken, hwakes' = hwakes, hgiven' = hgiven, hcleared' = hcleared, hdead' = hdead,
    keepAlarm,
  }

  // the banto posts the answer to the question of an answered ask without reading the user's answer; the ask counts
  // as relayed (ask::Relayed::Answered). The fixed design refuses this post answer
  action BantoAnswer(a: int): bool = all {
    ANSWER_BEFORE_RELAY,
    banto == "working",
    ask.get(a) == "answered",
    ask' = ask.set(a, "relayed"),
    lostAnswer' = true,
    unnamed' = unnamed, stopAgain' = stopAgain, keepNext,
    rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, stopNamed' = stopNamed,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepReason, keepRest, keepLife, keepConv, keepHeld,
    keepAlarm,
  }

  // the Stop checks: askrelay blocks once for unrelayed asks no earlier block named, and names (marks) every unrelayed
  // ask; nextcheck blocks a reply with an unrecorded next step unless this Stop is a continuation. Any block keeps the
  // turn going (the next Stop is a continuation); else the turn ends and a terminal banto's watcher starts
  action BantoStop: bool = {
    val fresh = unrelayed.exists(a => not(stopNamed.get(a)))
    val askBlock = (fresh or (STOP_EVERY_TURN and unrelayed != Set())) and not(NO_STOP_BLOCK)
    val nextBlock = unrec and not(NEXT_NO_CHECK) and (not(stopActive) or NEXT_EVERY_STOP)
    // the turn ends and a new watcher starts: its take_watch_lock stops a watcher that marked the backlog hold and
    // has not given its exit 2
    val restart = not(askBlock or nextBlock) and surf == "term" and bw == "marked"
    all {
      banto == "working",
      not(woke),
      if (askBlock or nextBlock) all {
        banto' = banto, watcher' = watcher, woke' = true,
        stopNamed' = if (askBlock) A.mapBy(a => stopNamed.get(a) or unrelayed.contains(a)) else stopNamed,
        stopAgain' = (stopAgain or (askBlock and not(fresh))),
        unrec' = unrec, stopActive' = true, nextBlocked' = (nextBlocked or nextBlock),
        nextAgain' = (nextAgain or (nextBlock and nextBlocked)), endedUnrec' = endedUnrec,
      }
      else all {
        banto' = "idle", stopNamed' = stopNamed, woke' = woke, stopAgain' = stopAgain,
        // a watcher between its read of the backlog hold and its write goes on first (the model leaves out that the
        // new one stops it then: that loses nothing, the new one reads again)
        watcher' = if (surf == "term" and not(bw.in(Set("read", "readw")))) "poll" else watcher,
        endedUnrec' = (endedUnrec or (unrec and not(stopActive))),
        unrec' = false, stopActive' = false, nextBlocked' = false, nextAgain' = nextAgain,
      },
      promises' = promises,
      // a normal turn: hook::limited::clear removes the usage-limit mark
      lmark' = (lmark and LIMIT_MARK_STAYS), wokeLimited' = wokeLimited, limits' = limits, gen' = gen, keepHost,
      ask' = ask, rw' = rw, rwGiven' = rwGiven, rwDue' = rwDue, keepMsg, keepReason, keepRest, keepConv,
      keepHeld, keepAlarmOnly, lostAnswer' = lostAnswer, unnamed' = unnamed,
      bw' = if (restart) "none" else bw,
      bwin' = if (restart) "lost" else bwin,
      bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bt' = bt,
    }
  }

  // the banto writes a next step in its reply with no q<N>, B<N> or job name
  action BantoPromise: bool = all {
    banto == "working",
    not(unrec),
    promises < NEXTS,
    unrec' = true,
    promises' = promises + 1,
    stopActive' = stopActive, nextBlocked' = nextBlocked, endedUnrec' = endedUnrec, nextAgain' = nextAgain,
    lostAnswer' = lostAnswer, unnamed' = unnamed, stopAgain' = stopAgain,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHeld, keepAlarm,
  }

  // the banto records the step (bnt queue add, bnt backlog add) and writes its ID in the item, or removes the item
  action BantoRecord: bool = all {
    banto == "working",
    unrec,
    unrec' = false,
    promises' = promises, stopActive' = stopActive, nextBlocked' = nextBlocked, endedUnrec' = endedUnrec,
    nextAgain' = nextAgain,
    lostAnswer' = lostAnswer, unnamed' = unnamed, stopAgain' = stopAgain,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHeld, keepAlarm,
  }

  action BantoTurn: bool = all {
    banto == "idle",
    misses < MISS,
    misses' = misses + 1,
    banto' = "working",
    // its UserPromptSubmit: hook::limited::clear removes the usage-limit mark
    lmark' = (lmark and LIMIT_MARK_STAYS), wokeLimited' = wokeLimited, limits' = limits, gen' = gen, keepHost,
    deaths' = deaths, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepConv, keepHist, keepHeld,
    keepAlarm,
  }

  action BantoDie: bool = all {
    alive,
    deaths < DEATHS,
    deaths' = deaths + 1,
    banto' = "gone",
    watcher' = "off",
    woke' = false,
    // the host ends with its conversation: its queue goes back as unprocessed (Handoff), and a new host has no hold
    hq' = false, hlim' = false, queues' = queues, passedLimited' = passedLimited,
    lmark' = lmark, wokeLimited' = wokeLimited, limits' = limits, gen' = gen,
    misses' = misses, keepMsg, keepAsk, keepReason, keepConv, keepHeld, keepAlarmOnly,
    // the watcher ends with the conversation: a backlog wake it marked is lost
    bw' = "none", bwin' = if (bw == "marked") "lost" else bwin,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bt' = bt,
    lostAnswer' = lostAnswer, unnamed' = unnamed, stopAgain' = stopAgain, endNext,
  }

  // the banto stops at its usage limit: it takes no wake until it goes on
  action BantoLimit: bool = all {
    banto.in(Set("idle", "working")),
    limits < LIMITS,
    limits' = limits + 1,
    banto' = "limited",
    watcher' = "off",
    woke' = false,
    lmark' = true, wokeLimited' = wokeLimited,
    // the SDK host reads the limit from its own stream and holds its queue (host.ts limitHold)
    hlim' = (surf == "sdk"), hq' = hq, queues' = queues, passedLimited' = passedLimited,
    gen' = gen, keepMsg, keepAsk, keepReason, keepRest, keepConv, keepHeld, keepAlarmOnly,
    // its watcher ends: a backlog wake it marked is lost
    bw' = "none", bwin' = if (bw == "marked") "lost" else bwin,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bt' = bt,
    lostAnswer' = lostAnswer, unnamed' = unnamed, stopAgain' = stopAgain, endNext,
  }

  // the limit ends and the banto goes on with its turn (its Stop check runs at the end)
  action BantoResume: bool = all {
    banto == "limited",
    banto' = "working",
    woke' = true,
    // the host sees it too (the new POST /input, or a result without error) and releases its hold
    hlim' = (hlim and HOST_HOLD_STAYS), hq' = hq, queues' = queues, passedLimited' = passedLimited,
    lmark' = lmark, wokeLimited' = wokeLimited, limits' = limits, gen' = gen,
    watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepConv, keepHist, keepHeld, keepAlarm,
  }

  // an input reaches the SDK host while the banto works: the host queues it (the user types in the UI, a POST /run
  // ends, or a post of bnt raced the start of the turn)
  action HostQueue: bool = all {
    surf == "sdk",
    banto == "working",
    not(hq),
    queues < QUEUED,
    hq' = true,
    queues' = queues + 1,
    hlim' = hlim, passedLimited' = passedLimited, lmark' = lmark, wokeLimited' = wokeLimited, limits' = limits,
    gen' = gen, banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepConv,
    keepHist, keepHeld, keepAlarm,
  }

  // the idle host passes its queued input (host.ts prompts()), unless it holds its queue after the usage limit; the
  // turn's UserPromptSubmit removes the mark like BantoTurn
  action HostPassQueued: bool = all {
    sdkIdle,
    hq,
    not(hlim) or HOST_PASS_WHILE_LIMITED,
    hq' = false,
    passedLimited' = (passedLimited or banto == "limited"),
    banto' = "working",
    lmark' = (lmark and LIMIT_MARK_STAYS),
    queues' = queues, hlim' = false, wokeLimited' = wokeLimited, limits' = limits, gen' = gen,
    woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepConv, keepHist, keepHeld, keepAlarm,
  }

  // a new conversation of the banto (its asks' woke_session is an older one); its start text has it read its inbox
  // first (handoff: the count of answered_open)
  action BantoNew: bool = all {
    banto == "gone",
    gen < GENS,
    gen' = gen + 1,
    banto' = "working",
    watcher' = "off",
    woke' = true,
    askWoke' = A.mapBy(a => false),
    askWakes' = askWakes,
    limits' = limits, keepLim, keepMsg, keepAsk, keepReason, keepRest, keepHist, keepHeld, keepAlarm,
  }

  // the lead holds the job with auto-merge on: a new hold, nothing read or woken for yet
  action Hold: bool = all {
    hold != "held",
    holds < HOLDS,
    hold' = "held",
    holds' = holds + 1,
    prTrouble' = false,
    prMerged' = false,
    hwoken' = HR.mapBy(r => false),
    hwakes' = 0,
    hgiven' = HR.mapBy(r => 0),
    hcleared' = HR.mapBy(r => 0),
    hdead' = hdead,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist,
    keepAlarm,
  }

  // the reader reads a change of the PR (trouble) or that it went away; a read with no change clears the mark, so a
  // trouble that comes back is a new situation and wakes again within HELD_MAX (heldpr::refresh, Seen::woken)
  action PrChange: bool = all {
    hold == "held",
    not(prMerged),
    prTrouble' = not(prTrouble),
    hwoken' = if (prTrouble) hwoken.set("trouble", false) else hwoken,
    hcleared' = if (prTrouble and hgiven.get("trouble") > hcleared.get("trouble"))
      hcleared.set("trouble", hcleared.get("trouble") + 1) else hcleared,
    hold' = hold, holds' = holds, prMerged' = prMerged, hwakes' = hwakes, hgiven' = hgiven, hdead' = hdead,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist,
    keepAlarm,
  }

  action PrMerge: bool = all {
    hold == "held",
    not(prMerged),
    prMerged' = true,
    prTrouble' = false,
    hold' = hold, holds' = holds, hwoken' = hwoken, hwakes' = hwakes, hgiven' = hgiven, hcleared' = hcleared, hdead' = hdead,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist,
    keepAlarm,
  }

  // the fixed design: bnt reopens a held job whose PR merged by itself (the lead takes it on), with no banto step
  action CloseMerged: bool = all {
    not(MERGE_WAKES_ONLY),
    hold == "held",
    prMerged,
    hold' = "open",
    prTrouble' = (prTrouble and HELD_NO_LIVE_CHECK),
    prMerged' = HELD_NO_LIVE_CHECK,
    holds' = holds, hwoken' = hwoken, hwakes' = hwakes, hgiven' = hgiven, hcleared' = hcleared, hdead' = hdead,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv, keepHist,
    keepAlarm,
  }

  // the alarm appears (a check of alarm::wakers finds it: a lead on its usage limit, a stuck verify, low space, ...).
  // With ALARM_CAP > 0 it is a new failed turn, also while the last one stands: no mark names it yet
  action AlarmUp: bool = all {
    not(alm) or ALARM_CAP > 0,
    aups < ALARMS,
    alm' = true,
    aups' = aups + 1,
    amark' = (amark and (ALARM_CAP == 0 or ALARM_FAULT == "no-time")),
    agiven' = if (ALARM_CAP == 0) agiven else 0,
    acnt' = acnt, awin' = awin,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepBack, keepQend,
  }

  // the alarm goes away (its cause is gone); its mark stays until a read of the wake check
  action AlarmClear: bool = all {
    alm,
    alm' = false,
    amark' = amark, agiven' = agiven, aups' = aups, acnt' = acnt, awin' = awin,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepBack, keepQend,
  }

  // a read of the wake check drops the mark of an alarm that is gone (wake::due), so its next appearance wakes again
  // (ALARM_CAP > 0: agiven stays while the failure stands, as only drop-standing drops the mark then)
  action AlarmDrop: bool = all {
    alarmDropDue,
    amark' = false,
    agiven' = if (alm) agiven else 0,
    acnt' = if (ALARM_FAULT == "drop-count") 0 else acnt,
    awin' = awin,
    alm' = alm, aups' = aups,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepBack, keepQend,
  }

  // time passes: the oldest wake for this agent's failures leaves the window (the ledger's entries are the newest ones)
  action AlarmFree: bool = all {
    awin > 0,
    awin' = awin - 1,
    acnt' = min(acnt, awin - 1),
    alm' = alm, amark' = amark, agiven' = agiven, aups' = aups,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepBack, keepQend,
  }

  // bnt backlog hold: a new hold of the open item (none, unheld, or a released one replaced), not woken for
  action BHold: bool = all {
    bstate != "held",
    bholds < BHOLDS,
    bw == "none",
    bt == "none",
    bstate' = "held",
    bholds' = bholds + 1,
    bmark' = false,
    bgiven' = 0,
    bbad' = bbad,
    bjob' = "running",
    bw' = bw, bt' = bt, bwin' = "none",
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepAlarmOnly,
  }

  // bnt backlog unhold before the release: the hold is gone (no release, no wake)
  action BUnhold: bool = all {
    bstate == "held",
    bstate' = "off",
    bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bw' = bw, bt' = bt, bwin' = bwin,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepAlarmOnly,
  }

  // the hold's after: job ends with success or failure
  action BJobEnd(o: str): bool = all {
    bstate == "held",
    bjob == "running",
    bjob' = o,
    bstate' = bstate, bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bw' = bw, bt' = bt, bwin' = bwin,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepAlarmOnly,
  }

  // the hold's after: job ended with any outcome (BACKLOG_SUCCESS_ONLY: only with success) and its time came
  def releaseDue: bool = bstate == "held" and bjob != "running"
    and (not(BACKLOG_SUCCESS_ONLY) or bjob == "success")
  // the hold is owed a wake: its job ended and the banto was not woken for it
  def backlogOwed: bool = bstate.in(Set("held", "released")) and bjob != "running" and bgiven == 0 and bwin != "lost"

  // a read of the wake check wrote the release once
  action BRelease: bool = all {
    releaseDue,
    bstate' = "released",
    bmark' = bmark, bholds' = bholds, bgiven' = bgiven, bbad' = bbad, bjob' = bjob, bw' = bw, bt' = bt, bwin' = bwin,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepAlarmOnly,
  }

  action keepForQ = all {
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepLife, keepConv,
    keepHist, keepHeld, keepBack, keepAlarmNoQ,
  }

  // bnt queue hold with an after: name (or queue add --after) of a queued item not started; a hold whose after: job
  // ended is replaced by unhold and hold (a new hold: its own wake)
  action QHold: bool = all {
    qstate != "started",
    qjob != "running",
    qholds < QHOLDS,
    qstate' = "held",
    qjob' = "running",
    qmark' = false,
    qgiven' = 0,
    qholds' = qholds + 1,
    qbad' = qbad,
    keepForQ,
  }

  // bnt queue unhold: the hold is gone (no wake for it)
  action QUnhold: bool = all {
    qstate == "held",
    qstate' = "off",
    qjob' = qjob, qmark' = qmark, qgiven' = qgiven, qholds' = qholds, qbad' = qbad,
    keepForQ,
  }

  // the hold's after: job ends with success or failure (done with failure or abort, or a cancelled q<ID>)
  action QJobEnd(o: str): bool = all {
    qstate == "held",
    qjob == "running",
    qjob' = o,
    qstate' = qstate, qmark' = qmark, qgiven' = qgiven, qholds' = qholds, qbad' = qbad,
    keepForQ,
  }

  // the banto starts the item: only once its hold counts as none (every after: job done with success; QEND_START_ANY:
  // ended with any outcome)
  action QStart: bool = all {
    qstate == "held",
    qjob == "success" or (QEND_START_ANY and qjob == "failure"),
    qstate' = "started",
    qbad' = (qbad or qjob != "success"),
    qjob' = qjob, qmark' = qmark, qgiven' = qgiven, qholds' = qholds,
    keepForQ,
  }

  val Finished = not(hold == "held" and prMerged) and A.forall(a => not(alarmOwed(a))) and not(releaseDue)
    and bw == "none" and bt == "none" and (not(able) or
    (M.forall(m => msg.get(m) != "unread") and unrelayed == Set() and Due == Set() and not(woke) and not(hq)))
  action Quiet: bool = all {
    Finished,
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepNew,
  }

  // The steps the system owes, in one predicate: time passing for a rewake, the watcher's and the tick's steps, the
  // SDK idle's delivery and ask wake, the banto's read and turn end, the close of a merged held job (the steps of the
  // environment, such as a post, an answer, a turn the banto starts by itself, a limit or a death, may happen but are
  // not owed). Stuck: none of them can happen, and the run is not finished (the explicit search runs with deadlock
  // checking off, so the bounded properties name it)
  val CanStep =
    A.exists(a => ask.get(a) == "answered" and not(rwDue.get(a)) and rw.get(a) < REWAKE_MAX)
    or (surf == "term" and watcher == "poll" and TermGives != Set())
    or (surf == "term" and watcher == "settle")
    or (surf == "sdk" and banto == "idle" and not(lmark) and wakers != Set())
    or (tickOn and tickPick != Set())
    or (sdkIdle and not(limitHolds) and (wakers == Set() or lmark) and A.exists(a => askWakeDue(a)))
    or banto == "working"
    or (sdkIdle and hq and (not(hlim) or HOST_PASS_WHILE_LIMITED))
    or (hold == "held" and prMerged and not(MERGE_WAKES_ONLY))
    or alarmDropDue
    or awin > 0
    or A.exists(a => alarmOwed(a))
    or releaseDue
    or bw != "none"
    or bt != "none"
    or Finished
  val Stuck = not(CanStep)

  action initWith(s: str): bool = all {
    surf' = s,
    banto' = "idle",
    woke' = false,
    msg' = M.mapBy(m => "none"),
    marked' = M.mapBy(m => false),
    wakes' = M.mapBy(m => 0),
    raised' = Flags.mapBy(x => false),
    rmark' = Flags.mapBy(x => false),
    rgiven' = Flags.mapBy(x => 0),
    ask' = A.mapBy(a => "none"),
    rw' = A.mapBy(a => 0),
    rwGiven' = A.mapBy(a => 0),
    rwDue' = A.mapBy(a => false),
    stopNamed' = A.mapBy(a => false),
    watcher' = if (s == "term") "poll" else "off",
    misses' = 0,
    deaths' = 0,
    askAge' = A.mapBy(a => 0),
    alarmShown' = A.mapBy(a => false),
    alarmAge' = A.mapBy(a => 0),
    bstate' = "none",
    bmark' = false,
    bholds' = 0,
    bgiven' = 0,
    bbad' = false,
    bjob' = "none",
    bAge' = 0,
    bw' = "none",
    bt' = "none",
    bwin' = "none",
    qstate' = "none",
    qjob' = "none",
    qmark' = false,
    qholds' = 0,
    qgiven' = 0,
    qbad' = false,
    qAge' = 0,
    limits' = 0,
    gen' = 0,
    askWoke' = A.mapBy(a => false),
    askWakes' = A.mapBy(a => 0),
    lostAnswer' = false,
    unnamed' = false,
    stopAgain' = false,
    hold' = "none",
    holds' = 0,
    prTrouble' = false,
    prMerged' = false,
    hwoken' = HR.mapBy(r => false),
    hwakes' = 0,
    hgiven' = HR.mapBy(r => 0),
    hcleared' = HR.mapBy(r => 0),
    hdead' = false,
    alm' = false,
    amark' = false,
    agiven' = 0,
    aups' = 0,
    aAge' = 0,
    acnt' = 0,
    awin' = 0,
    lmark' = false,
    wokeLimited' = false,
    hq' = false,
    queues' = 0,
    hlim' = false,
    passedLimited' = false,
    unrec' = false,
    stopActive' = false,
    nextBlocked' = false,
    promises' = 0,
    endedUnrec' = false,
    nextAgain' = false,
  }

  action init = {
    nondet s = Set("term", "sdk").oneOf()
    initWith(s)
  }

  pure def min(a: int, b: int): int = if (a < b) a else b

  action tick: bool = all {
    askAge' = A.mapBy(a => if (K_ASK >= 0 and ask.get(a) == "answered" and able) min(askAge.get(a) + 1, K_ASK + 1) else askAge.get(a)),
    alarmAge' = A.mapBy(a => if (K_ALARM >= 0 and alarmCause(a) and not(alarmShown.get(a))) min(alarmAge.get(a) + 1, K_ALARM + 1) else 0),
    aAge' = if (K_AWAKE >= 0 and alarmWaits and able) min(aAge + 1, K_AWAKE + 1) else 0,
    bAge' = if (K_BACK >= 0 and backlogOwed and able) min(bAge + 1, K_BACK + 1) else 0,
    qAge' = if (K_QEND >= 0 and qendOwed and able) min(qAge + 1, K_QEND + 1) else 0,
  }

  // the status read shows the alarm of an answered ask that has a cause for it (no step of the banto)
  action Alarm(a: int): bool = all {
    alarmOwed(a),
    alarmShown' = alarmShown.set(a, true),
    banto' = banto, woke' = woke, watcher' = watcher, keepMsg, keepAsk, keepReason, keepRest, keepNew,
  }

  action system = {
    nondet m = M.oneOf()
    nondet a = A.oneOf()
    nondet x = Flags.oneOf()
    nondet o = Set("success", "failure").oneOf()
    any {
      all {
        any {
          Post(m), Raise(x), Answer(a), Minute(a),
          WatchSee, WatchWake, SdkIdle, SdkAskWake(a), SdkTick,
          BantoRead, BantoAnswer(a), BantoStop, BantoPromise, BantoRecord, BantoTurn, BantoDie, BantoLimit,
          BantoResume, BantoNew,
          HostQueue, HostPassQueued,
          Hold, PrChange, PrMerge, CloseMerged,
          AlarmUp, AlarmClear, AlarmDrop, AlarmFree,
          BHold, BUnhold, BJobEnd(o), BRelease,
          QHold, QUnhold, QJobEnd(o), QStart,
          WatchBMark, WatchBExit, WatchBDie, TickBMark, TickBDie,
          Quiet,
        },
        alarmShown' = alarmShown,
      },
      Alarm(a),
    }
  }

  // one step that takes action a (the tests use it to pick the action); byAlarm takes the alarm of ask a
  action by(a: bool): bool = all { a, alarmShown' = alarmShown, tick, surf' = surf }
  action byAlarm(a: int): bool = all { Alarm(a), tick, surf' = surf }

  action step = all { any { all { system, surf' = surf }, BMove }, tick }

  // ---- properties (stage 20a, 5.2: 7 to 10) ----
  // 7. one message wakes the banto at most once, whichever path
  val OneWakePerMessage = M.forall(m => wakes.get(m) <= 1)
  // 8. a mark is written only for a wake the banto got (also the held PR's marks of a hold; the backlog hold's is
  // BacklogWakeNotLost, since the watcher writes it before its exit 2)
  val WokenIsReceived = M.forall(m => marked.get(m) implies wakes.get(m) >= 1)
    and Flags.forall(x => rmark.get(x) implies rgiven.get(x) >= 1)
    and A.forall(a => rw.get(a) == rwGiven.get(a))
    and HR.forall(r => hwoken.get(r) implies hgiven.get(r) >= 1)
    and (amark implies agiven >= 1)
    and (qmark implies qgiven >= 1)
  // 9. the path the banto is on gives the same reasons as the one judgment (the kick only on the terminal)
  val BothSurfacesAgree = if (surf == "term") TermGives == Due else SdkGives == Due.filter(x => x != "kick")
  // 10. an answered ask is relayed within K_ASK steps while the banto can work (and the run does not stop before)
  val AnsweredAskRelayedWithinK = K_ASK < 0 or A.forall(a => askAge.get(a) <= K_ASK and not(ask.get(a) == "answered" and able and Stuck))

  // an answered ask that waits on a banto that is gone or limited, or that is past its rewakes, is in the alarms of
  // status (the alarm a status read would show; NO_UNRELAYED_ALARM: none)
  def alarmed(a: int): bool = not(NO_UNRELAYED_ALARM) and alarmCause(a)
  // someone knows of every answered ask: the banto can work on it and the run goes on, or the alarm names it
  val UnrelayedIsAlarmed = A.forall(a => not(ask.get(a) == "answered" and not(alarmed(a)) and (not(able) or Stuck)))
  // an answered ask that has a cause for the alarm is relayed or alarmed within K_ALARM steps (and the run does not
  // stop before)
  val UnrelayedIsAlarmedWithinK = K_ALARM < 0 or A.forall(a =>
    alarmAge.get(a) <= K_ALARM and not(alarmCause(a) and not(alarmShown.get(a)) and Stuck))
  // no rewake is due for an ask that was relayed
  val NoWakeForRelayed = rewakeDue.forall(a => ask.get(a) == "answered")
  // every rewake names every answered ask that is not relayed
  val EveryAnsweredAskNamed = not(unnamed)
  // the banto relays only answers it read: it never answers a question whose ask has an answer it did not read
  val NoLostAskAnswer = not(lostAnswer)
  // every Stop block names an ask that no earlier block named, so the Stop blocks at most once per unrelayed ask
  val StopBlocksOncePerAsk = not(stopAgain)
  // one answered ask wakes the banto at most ASK_WAKES_MAX times, however many conversations it has
  val AskWakesBounded = A.forall(a => askWakes.get(a) <= ASK_WAKES_MAX)
  // the held PR wakes the banto only for a job that is held; a reason wakes again only after it went away, and one
  // hold wakes at most HELD_MAX times
  val HeldWakeOncePerEpisode = not(hdead) and hwakes <= HELD_MAX
    and HR.forall(r => hgiven.get(r) <= 1 + hcleared.get(r))
  // a held job whose PR merged is reopened (the run does not stop while it is held)
  val MergedHeldCloses = not(hold == "held" and prMerged and Stuck)
  // a backlog hold wakes the banto at most once, unless a tick ended after its post and before its mark
  val BacklogWakeOncePerHold = bgiven <= 1 or bwin == "dup"
  // a backlog hold marked woken for has woken the banto, unless the watcher is between its mark and its exit 2, or the
  // watcher or its conversation ended there
  val BacklogWakeNotLost = (bmark and bgiven == 0) implies (bw == "marked" or bwin == "lost")
  // a backlog hold wakes the banto only once it is released: never before, never after an unhold
  val BacklogWakeOnlyReleased = not(bbad)
  // a backlog hold whose after: job ended, with any outcome, is woken for within K_BACK steps while the banto can work
  // (and the run does not stop before)
  val BacklogEndedWokenWithinK = K_BACK < 0 or (bAge <= K_BACK and not(backlogOwed and able and Stuck))
  // a queue hold whose after: job ended without success wakes the banto at most once
  val QueueEndWakeOncePerHold = qgiven <= 1
  // a queued item never starts after its after: job ended without success
  val QueueEndNeverStarts = not(qbad)
  // a queue hold whose after: job ended without success is woken for within K_QEND steps while the banto can work (and
  // the run does not stop before)
  val QueueEndWokenWithinK = K_QEND < 0 or (qAge <= K_QEND and not(qendOwed and able and Stuck))
  // an alarm wakes the banto at most once while it stays (until its mark is dropped after it went away); with
  // ALARM_CAP > 0, at most once for each failed turn
  val AlarmWakeOncePerEpisode = agiven <= 1
  // the failed turns of one agent wake the banto at most ALARM_CAP times in a window
  val AlarmWakesWithinCap = ALARM_CAP == 0 or awin <= ALARM_CAP
  // an alarm is woken for within K_AWAKE steps while the banto can work (and the run does not stop before); with
  // ALARM_CAP > 0 the steps count while the window has a free place
  val AlarmWokenWithinK = K_AWAKE < 0 or (aAge <= K_AWAKE and not(alarmWaits and able and Stuck))

  // no ask wake, tick wake or free-slot wake reaches the banto while it has the usage-limit mark
  val NoWakeWhileLimited = not(wokeLimited)
  // a held wake goes out once the mark is gone: the run does not stop with an ask wake or a reason of the tick (rewake,
  // stale, held PR, alarm, free slot) due to an idle SDK banto
  val HeldWakeSentAfterLimit =
    not(surf == "sdk" and banto == "idle" and (A.exists(a => askWakeDue(a)) or SdkGives.exclude(Set("unread")) != Set())
      and Stuck)

  // the SDK host passes no queued input while the banto is on its usage limit (the turn would fail again and spend it)
  val NoHostPassWhileLimited = not(passedLimited)
  // a held input passes once the limit is gone: the run does not stop with a queued input and an idle SDK banto
  val QueuedPassedAfterLimit = not(surf == "sdk" and banto == "idle" and hq and Stuck)

  // a turn of the banto never ends with a next step that has no row in bnt unless a Stop of that turn blocked
  val NextStepsBlocked = not(endedUnrec)
  // the next-steps check blocks at most once per turn
  val NextBlockOncePerTurn = not(nextAgain)

  val Safety = OneWakePerMessage and WokenIsReceived and BothSurfacesAgree and NoWakeForRelayed
    and EveryAnsweredAskNamed and NoLostAskAnswer and AskWakesBounded and HeldWakeOncePerEpisode and StopBlocksOncePerAsk
    and AlarmWakeOncePerEpisode and AlarmWakesWithinCap and NoWakeWhileLimited and NoHostPassWhileLimited
    and NextStepsBlocked and NextBlockOncePerTurn and BacklogWakeOncePerHold and BacklogWakeOnlyReleased
    and BacklogWakeNotLost and QueueEndWakeOncePerHold and QueueEndNeverStarts
  val Bounded = AnsweredAskRelayedWithinK and UnrelayedIsAlarmed and UnrelayedIsAlarmedWithinK and MergedHeldCloses
    and AlarmWokenWithinK and HeldWakeSentAfterLimit and QueuedPassedAfterLimit and BacklogEndedWokenWithinK
    and QueueEndWokenWithinK

  val TypeOK = all {
    surf.in(Set("term", "sdk")),
    banto.in(Set("idle", "working", "limited", "gone")),
    woke.in(Set(false, true)),
    msg.in(setOfMaps(M, Set("none", "unread", "read"))),
    marked.in(setOfMaps(M, Set(false, true))),
    wakes.in(setOfMaps(M, 0.to(2))),
    raised.in(setOfMaps(Flags, Set(false, true))),
    rmark.in(setOfMaps(Flags, Set(false, true))),
    rgiven.in(setOfMaps(Flags, 0.to(2))),
    ask.in(setOfMaps(A, Set("none", "answered", "relayed"))),
    rw.in(setOfMaps(A, 0.to(REWAKE_MAX))),
    rwGiven.in(setOfMaps(A, 0.to(REWAKE_MAX))),
    rwDue.in(setOfMaps(A, Set(false, true))),
    stopNamed.in(setOfMaps(A, Set(false, true))),
    watcher.in(Set("off", "poll", "settle")),
    misses.in(0.to(MISS)),
    deaths.in(0.to(DEATHS)),
    askAge.in(setOfMaps(A, 0.to(if (K_ASK < 0) 0 else K_ASK + 1))),
    alarmShown.in(setOfMaps(A, Set(false, true))),
    alarmAge.in(setOfMaps(A, 0.to(if (K_ALARM < 0) 0 else K_ALARM + 1))),
    limits.in(0.to(LIMITS)),
    gen.in(0.to(GENS)),
    askWoke.in(setOfMaps(A, Set(false, true))),
    askWakes.in(setOfMaps(A, 0.to(ASK_WAKES_MAX + 1))),
    lostAnswer.in(Set(false, true)),
    unnamed.in(Set(false, true)),
    stopAgain.in(Set(false, true)),
    hold.in(Set("none", "held", "open")),
    holds.in(0.to(HOLDS)),
    prTrouble.in(Set(false, true)),
    prMerged.in(Set(false, true)),
    hwoken.in(setOfMaps(HR, Set(false, true))),
    hwakes.in(0.to(HELD_MAX)),
    hgiven.in(setOfMaps(HR, 0.to(HELD_MAX))),
    hcleared.in(setOfMaps(HR, 0.to(HELD_MAX))),
    hdead.in(Set(false, true)),
    alm.in(Set(false, true)),
    amark.in(Set(false, true)),
    agiven.in(0.to(2)),
    aups.in(0.to(ALARMS)),
    aAge.in(0.to(if (K_AWAKE < 0) 0 else K_AWAKE + 1)),
    acnt.in(0.to(if (ALARM_CAP == 0) 0 else ALARM_CAP + 1)),
    awin.in(0.to(if (ALARM_CAP == 0) 0 else ALARM_CAP + 1)),
    lmark.in(Set(false, true)),
    wokeLimited.in(Set(false, true)),
    hq.in(Set(false, true)),
    queues.in(0.to(QUEUED)),
    hlim.in(Set(false, true)),
    passedLimited.in(Set(false, true)),
    unrec.in(Set(false, true)),
    stopActive.in(Set(false, true)),
    nextBlocked.in(Set(false, true)),
    promises.in(0.to(NEXTS)),
    endedUnrec.in(Set(false, true)),
    nextAgain.in(Set(false, true)),
    bstate.in(Set("none", "held", "released", "off")),
    bmark.in(Set(false, true)),
    bholds.in(0.to(BHOLDS)),
    bgiven.in(0.to(2)),
    bbad.in(Set(false, true)),
    bjob.in(Set("none", "running", "success", "failure")),
    bAge.in(0.to(if (K_BACK < 0) 0 else K_BACK + 1)),
    bw.in(Set("none", "read", "readw", "marked")),
    bt.in(Set("none", "posted")),
    bwin.in(Set("none", "dup", "lost")),
    qstate.in(Set("none", "held", "off", "started")),
    qjob.in(Set("none", "running", "success", "failure")),
    qmark.in(Set(false, true)),
    qholds.in(0.to(QHOLDS)),
    qgiven.in(0.to(2)),
    qbad.in(Set(false, true)),
    qAge.in(0.to(if (K_QEND < 0) 0 else K_QEND + 1)),
  }

  val Lemmas = all {
    // a mark only on a posted message; a message marked was woken for exactly once
    M.forall(m => msg.get(m) == "none" implies (not(marked.get(m)) and wakes.get(m) == 0)),
    M.forall(m => wakes.get(m) >= 1 implies marked.get(m)),
    // a reason given was marked; the kick only on the terminal
    Flags.forall(x => rgiven.get(x) >= 1 implies rmark.get(x)),
    Flags.forall(x => rmark.get(x) implies raised.get(x)),
    raised.get("kick") implies surf == "term",
    // only a terminal banto has a watcher, and only while it can work
    (surf == "sdk" or not(able)) implies watcher == "off",
    // an ask not answered was never woken for
    A.forall(a => ask.get(a) == "none" implies (askWakes.get(a) == 0 and not(askWoke.get(a)))),
    // a held PR reason given was marked, until it went away; it went away at most once per wake
    HR.forall(r => hgiven.get(r) <= hcleared.get(r) + (if (hwoken.get(r)) 1 else 0)),
    HR.forall(r => hcleared.get(r) <= hgiven.get(r)),
    // each held PR wake counts in hwakes
    HR.forall(r => hgiven.get(r) <= hwakes),
    // the alarm's mark is there exactly when it was woken for since the last drop; no alarm, no mark
    amark iff agiven >= 1,
    (amark or alm) implies aups >= 1,
    // a banto stopped on its limit has the mark
    banto == "limited" implies lmark,
    // only the SDK host queues; it holds exactly while the SDK banto is on its limit
    hq implies (surf == "sdk" and queues >= 1),
    hlim iff (surf == "sdk" and banto == "limited"),
    // the next steps belong to a turn: none outside one; the check's block is a block of the turn
    banto != "working" implies not(unrec or stopActive or nextBlocked),
    nextBlocked implies stopActive,
    // the backlog hold's wake in flight: the watcher read a released hold not woken for, or marked it and owes its
    // exit 2; the tick posted and owes its mark. Else the mark is there exactly when it was woken for, but for a death
    // in a window
    bw != "none" implies (surf == "term" and able and watcher == "off" and bstate == "released" and bt == "none"),
    bw.in(Set("read", "readw")) implies (not(bmark) and bgiven == 0 and bwin == "none"),
    bw == "marked" implies (bmark and bgiven == 0 and bwin == "none"),
    bt == "posted" implies (surf == "sdk" and bstate == "released" and not(bmark) and bgiven >= 1),
    bmark implies (bgiven >= 1 or bw == "marked" or bwin == "lost"),
    (bgiven >= 1 and not(bmark)) implies (bt == "posted" or bwin == "dup"),
    bwin == "dup" implies surf == "sdk",
    bwin == "lost" implies (bmark and bgiven == 0),
    bstate == "none" implies (bholds == 0 and bgiven == 0 and bjob == "none" and bw == "none" and bt == "none"
      and bwin == "none"),
    bstate != "none" implies bjob != "none",
    // a hold is released only after its job ended
    bstate == "released" implies bjob != "running",
    // the queue hold's mark is there exactly when it was woken for; a wake only for a hold whose job failed; a start
    // only after success
    qmark iff qgiven >= 1,
    qgiven >= 1 implies (qjob == "failure" and qstate != "none"),
    qstate == "none" implies (qholds == 0 and qjob == "none" and qgiven == 0),
    qstate != "none" implies (qholds >= 1 and qjob != "none"),
    qstate == "started" implies qjob == "success",
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// Unless an instance says otherwise: one ask (three rewakes at most), both surfaces (chosen at init), one death, two
// turns the banto ends without relaying an ask; the stale notice and the held PR (raised once) as the time-based
// reasons; no limit, no new conversation, no held job

// the safety properties (the inductive invariant Ind) with two messages, two asks, every time-based reason, a limit, a
// new conversation and two holds; the clock is off (K = -1)
module WakeBase {
  import Wake(M = 1.to(2), A = 1.to(2), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale", "held", "free"), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 2, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 2, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 1, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 1, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 2, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 2, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*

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

  // the Stop blocks for an answered ask and names it; an ask with a smaller ID answered later (the banto read without
  // relaying) blocks the next Stop once more, and no block names only asks named before
  run stopBlocksOncePerAskTest =
    initWith("term")
      .then(by(Answer(2)))
      .then(by(BantoTurn))
      .then(by(BantoStop))
      .expect(woke and stopNamed.get(2) and not(stopNamed.get(1)))
      .then(by(Answer(1)))
      .then(by(BantoRead))
      .then(by(BantoStop))
      .expect(not(stopAgain) and (ask.get(1) == "relayed" or (woke and stopNamed.get(1))))

  // a reply with a next step that has no row is blocked once; the continuation ends the turn even if the step is
  // still there, and a recorded step ends the turn with no block
  run nextStepBlockedOnceTest =
    initWith("term")
      .then(by(BantoTurn))
      .then(by(BantoPromise))
      .then(by(BantoStop))
      .expect(woke and stopActive and nextBlocked and banto == "working")
      .then(by(BantoRead))
      .then(by(BantoStop))
      .expect(banto == "idle" and not(unrec) and Safety)

  // an SDK banto: the tick marks a reason only when the host took the input (a closed host leaves no mark)
  run sdkTickMarksAfterPostTest =
    initWith("sdk")
      .then(by(Raise("stale")))
      .then(by(SdkTick))
      .expect((rmark.get("stale") iff rgiven.get("stale") == 1) and (rmark.get("stale") iff banto == "working"))

  // an SDK banto on its usage limit is not woken for an answer; after its next normal turn the idle wakes it once
  run limitedBantoAskWakeTest =
    initWith("sdk")
      .then(by(BantoLimit))
      .then(by(Answer(1)))
      .expect(banto == "limited" and lmark and not(askWoke.get(1)) and not(wokeLimited))
      .then(by(BantoResume))
      .expect(banto == "working" and lmark)

  // the SDK host holds an input that came during a turn that ended on the usage limit; when the banto goes on, the
  // host releases it and passes it at the next idle
  run limitedHostHoldsQueueTest =
    initWith("sdk")
      .then(by(BantoTurn))
      .then(by(HostQueue))
      .then(by(BantoLimit))
      .expect(banto == "limited" and hq and hlim and not(passedLimited))
      .then(by(BantoResume))
      .expect(hq and not(hlim))
      .then(by(BantoRead))
      .then(by(BantoStop))
      .then(by(HostPassQueued))
      .expect(banto == "working" and not(hq) and not(lmark) and not(passedLimited))

  // a held job whose PR merged is reopened by bnt, with no wake the banto must act on
  run mergedHeldClosesTest =
    initWith("term")
      .then(by(Hold))
      .then(by(PrMerge))
      .then(by(CloseMerged))
      .expect(hold == "open" and Due == Set())

  // an answered ask on a banto that is gone is in the alarms
  run goneBantoAlarmTest =
    initWith("term")
      .then(by(Answer(1)))
      .then(by(BantoDie))
      .expect(alarmed(1) and UnrelayedIsAlarmed)
      .then(byAlarm(1))
      .expect(alarmShown.get(1) and not(alarmOwed(1)))

  // an alarm wakes an idle terminal banto once; after it went away and its mark was dropped, it wakes once again
  run alarmWakesOncePerEpisodeTest =
    initWith("term")
      .then(by(AlarmUp))
      .then(by(WatchSee))
      .then(by(WatchWake))
      .expect(amark and agiven == 1 and banto == "working" and Due == Set())
      .then(by(BantoRead))
      .then(by(BantoStop))
      .expect(watcher == "poll" and TermGives == Set())
      .then(by(AlarmClear))
      .then(by(AlarmDrop))
      .then(by(AlarmUp))
      .expect(TermGives == Set("alarm") and agiven == 0)
      .then(by(WatchSee))
      .then(by(WatchWake))
      .expect(agiven == 1 and Safety)

  // a released backlog hold wakes an idle terminal banto once; an unhold before the release means no wake
  run backlogWakesOnceTest =
    initWith("term")
      .then(by(BHold))
      .expect(Due == Set())
      .then(by(BJobEnd("success")))
      .then(by(BRelease))
      .then(by(WatchSee))
      .then(by(WatchWake))
      .expect(bw == "read" and banto == "idle" and not(bmark))
      .then(by(WatchBMark))
      .expect(bw == "marked" and bmark and bgiven == 0 and Due == Set() and Safety)
      .then(by(WatchBExit))
      .expect(bgiven == 1 and bmark and banto == "working" and Due == Set())
      .then(by(BHold))
      .then(by(BUnhold))
      .expect(Due == Set() and Safety)

  // a backlog hold whose after: job failed is released and wakes an idle terminal banto once
  run backlogWakesAfterFailureTest =
    initWith("term")
      .then(by(BHold))
      .then(by(BJobEnd("failure")))
      .expect(Due == Set() and releaseDue)
      .then(by(BRelease))
      .expect(Due == Set("backlog"))
      .then(by(WatchSee))
      .then(by(WatchWake))
      .then(by(WatchBMark))
      .then(by(WatchBExit))
      .expect(bgiven == 1 and bmark and Due == Set() and Safety)

  // a queue hold whose after: job failed stays held and wakes an idle terminal banto once; a new hold wakes again
  run queueEndWakesOnceTest =
    initWith("term")
      .then(by(QHold))
      .then(by(QJobEnd("failure")))
      .expect(Due == Set("qend"))
      .then(by(WatchSee))
      .then(by(WatchWake))
      .expect(qgiven == 1 and qmark and qstate == "held" and banto == "working" and Due == Set() and Safety)
      .then(by(QHold))
      .then(by(QJobEnd("failure")))
      .expect(Due == Set("qend") and qgiven == 0)

  // a queue hold whose after: job succeeded wakes nobody for it and the item starts
  run queueEndSuccessStartsTest =
    initWith("sdk")
      .then(by(QHold))
      .then(by(QJobEnd("success")))
      .expect(Due == Set() and tickPick == Set())
      .then(by(QStart))
      .expect(qstate == "started" and qgiven == 0 and Safety)

  // a watcher that dies after its backlog mark and before its exit 2 loses the wake: the property names the death
  run backlogWatcherDeathLosesTest =
    initWith("term")
      .then(by(BHold))
      .then(by(BJobEnd("success")))
      .then(by(BRelease))
      .then(by(WatchSee))
      .then(by(WatchWake))
      .then(by(WatchBMark))
      .then(by(WatchBDie))
      .expect(bmark and bgiven == 0 and bwin == "lost" and Due == Set() and watcher == "poll" and Safety)

  // the tick posts the backlog wake and only then marks it (a tick that ends between them leaves the hold due: the
  // searches of WakeBacklog reach it)
  run backlogTickMarksAfterPostTest =
    initWith("sdk")
      .then(by(BHold))
      .then(by(BJobEnd("success")))
      .then(by(BRelease))
      .then(by(SdkTick))
      .expect(not(bmark) and ((bt == "posted") iff (bgiven == 1 and banto == "working")) and Safety)
}

// every state with one message, the bounded properties (two messages took three minutes; the inductive check has them)
module WakeAll {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = 8,
    TIMED = Set("stale", "held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with the free slot as the only time-based reason (beside the stale notice and the held PR it made the
// search too large)
module WakeFreeSlot {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = 8,
    TIMED = Set("free"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask, a limit and a new conversation (no time-based reason)
module WakeLimited {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = 8,
    TIMED = Set(), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask, a limit and an alarm that appears twice (no time-based reason)
module WakeAlarm {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 2, K_AWAKE = 20, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask (one rewake, one turn without its relay; WakeAlarm has the rest) and an agent
// whose turn fails five times (agent-limited), with at most three wakes in a window
module WakeFail {
  import Wake(M = Set(1), A = Set(1), MISS = 1, DEATHS = 1, REWAKE_MAX = 1, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 5, K_AWAKE = 20, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 3, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeFail where the mark does not name the failure: a failure after a "go on" is never woken for while the old mark is
// there
module WakeFailNoTime {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 2, K_AWAKE = 20, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 3, ALARM_FAULT = "no-time",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeFail with no cap: a fourth failure in the window wakes the banto
module WakeFailNoCap {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 4, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 3, ALARM_FAULT = "no-cap",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeFail where the count goes with the mark: a "go on" and a read of the wake check free every place
module WakeFailDropCount {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 4, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 3, ALARM_FAULT = "drop-count",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeFail where the mark goes with the window while its failure stands: the same failure wakes twice
module WakeFailDropStanding {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 1, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 3, ALARM_FAULT = "drop-standing",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask and the held job held twice
module WakeHeld {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 2, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask and the backlog item held twice; the clock of BacklogEndedWokenWithinK on
module WakeBacklog {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 2, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = 24, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask and the queued item held twice; the clock of QueueEndWokenWithinK on
module WakeQueueEnd {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 2, K_QEND = 24, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// broken variants: each must break its property
module WakeNoUnreadMark {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale", "held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = true, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

module WakeMarkBeforePost {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale", "held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = true, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

module WakeSdkSkipsHeld {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale", "held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = true, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeAll with no rewake
module WakeNoRewake {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = -1,
    TIMED = Set("stale", "held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = true,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// one rewake and one turn the banto ends without relaying: then only the block at Stop makes it relay (the same
// instance with the block passes)
module WakeNoStopBlock {
  import Wake(M = Set(1), A = Set(1), MISS = 1, DEATHS = 1, REWAKE_MAX = 1, K_ASK = 20, K_ALARM = -1,
    TIMED = Set("stale", "held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = true, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

module WakeRelayedRewake {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = true, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeHeld with no look at the hold
module WakeHeldNoLiveCheck {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 2, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = true, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeHeld with the held mark of a deferred input
module WakeHeldMarkDeferred {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 2, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = true,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeHeld with no held mark: a trouble that stays wakes the banto at every read
module WakeHeldNoMark {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 1, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = true, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// no alarm for an answered ask on a banto that is gone or limited, with the clock of the alarm on
module WakeNoUnrelayedAlarm {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = 2,
    TIMED = Set(), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = true, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// no alarm for an answered ask on a banto that is gone or limited, with the clock of the alarm off
module WakeNoUnrelayedAlarmUntimed {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = true, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// the Stop blocks at every Stop while an unrelayed ask is left (the code before this rule): a turn that does not relay
// the ask meets a second block for it
module WakeStopEveryTurn {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = true,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// broken: the Stop has no next-steps check, so a turn ends with a next step that has no row in bnt
module WakeNextNoCheck {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 1, NEXT_NO_CHECK = true, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// broken: the next-steps check does not read stop_hook_active, so a turn that does not record the step meets a second
// block
module WakeNextEveryStop {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 1, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = true,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// two asks, one rewake each
module WakeRewakeNamesDue {
  import Wake(M = Set(1), A = 1.to(2), MISS = 2, DEATHS = 1, REWAKE_MAX = 1, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = true, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// one ask and a new conversation
module WakeAskWakeEachConversation {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = true, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// a merged PR that only wakes the banto: one wake per hold (the first goes to a change before the merge) and one
// turn the banto may spend on something else; no death, so no deferred input
module WakeMergeWakesOnly {
  import Wake(M = Set(1), A = Set(1), MISS = 1, DEATHS = 0, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("held"), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 1, HELD_MAX = 1,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = true, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// the banto relays an answer to a question without reading the answered ask on it first
module WakeAnswerBeforeRelay {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = true,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeAlarm with no alarm mark: an alarm that stays wakes the banto at every read
module WakeAlarmNoMark {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 1, K_AWAKE = -1, NO_ALARM_MARK = true, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeAlarm where only the terminal watcher gives the alarm: an idle SDK banto is never woken for it
module WakeAlarmNoTick {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 1, K_AWAKE = 20, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = true,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask, a limit, a new conversation and the free slot: the ask wake and the free
// slot held while the banto has the usage-limit mark go out after its next normal turn
module WakeLimitedFree {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("free"), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeLimitedFree with the code before the hold: the idle SDK host of a limited banto takes the ask wake and the free
// slot
module WakeWakeWhileLimited {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("free"), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = true, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeLimitedFree where a normal turn does not remove the mark: the held free slot never goes out
module WakeLimitMarkStays {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("free"), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = true,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with one message, one ask, a limit and an alarm, the stale notice and the rewake (no new conversation):
// the tick's reasons held while the banto has the usage-limit mark go out after its next normal turn
module WakeLimitedTick {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale"), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 1, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeLimitedTick with the tick before the hold (only the free slot read the mark): the idle SDK host of a limited
// banto takes the stale notice, the rewake or the alarm
module WakeTickWhileLimited {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale"), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 1, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = true, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeLimitedTick where a normal turn does not remove the mark: the held stale notice, rewake or alarm never goes out
module WakeTickLimitMarkStays {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set("stale"), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 1, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = true,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// every state with an input queued in the SDK host and a usage limit (docs/decisions/20261205-sdk-host-hold-after-limit.md)
module WakeLimitedQueue {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = 8,
    TIMED = Set(), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 1, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}
// broken: the host passes its queued input after a turn that ended on the usage limit (the code before the hold)
module WakeHostPassWhileLimited {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = 8,
    TIMED = Set(), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 1, HOST_PASS_WHILE_LIMITED = true, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}
// broken: the host never releases its limit hold
module WakeHostHoldStays {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = 20, K_ALARM = 8,
    TIMED = Set(), LIMITS = 1, GENS = 1, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 1, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = true,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklog with no woken mark: a released hold wakes the banto at every read
module WakeBacklogNoMark {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = true, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklog that wakes for a hold before its release
module WakeBacklogEarly {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = true, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklog that releases a hold only when its after: job ended with success: a failed job never wakes the banto
module WakeBacklogSuccessOnly {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = 24, BACKLOG_SUCCESS_ONLY = true,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklog that still wakes for a hold after bnt backlog unhold
module WakeBacklogAfterUnhold {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = true, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklog with one hold where the banto may move from the terminal to the Agent SDK: the watcher and the tick
// both work on the hold (the clock is off: WakeBacklog checks the bound)
module WakeBacklogMove {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = true, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklogMove whose watcher marks the hold with no read again inside its write: two wakes
module WakeBacklogNoReread {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = true, BACKLOG_NO_REREAD = true,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklogMove whose watcher reads again only whether the hold is woken for: it marks after the tick posted
// and before the tick marked, two wakes
module WakeBacklogRereadWokenOnly {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = true, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = true, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// WakeBacklog whose watcher marks the hold at its first read, before the settle: the wake is lost with no death
module WakeBacklogMarkAtSee {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 1, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = true,
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// broken: no wake for a queue hold whose after: job failed (the code before this record)
module WakeQueueEndNoWake {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 2, K_QEND = 24, QEND_NO_WAKE = true, QEND_NO_MARK = false, QEND_START_ANY = false).*
}

// broken: the wake for a queue hold whose after: job failed writes no mark
module WakeQueueEndNoMark {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 2, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = true, QEND_START_ANY = false).*
}

// broken: the item starts once its after: job ended with any outcome
module WakeQueueEndStartAny {
  import Wake(M = Set(1), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 3, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 0, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
    NO_UNREAD_MARK = false, MARK_BEFORE_POST = false, SDK_SKIPS_HELD = false, NO_REWAKE = false,
    NO_STOP_BLOCK = false, RELAYED_REWAKE = false, HELD_NO_LIVE_CHECK = false, HELD_MARK_DEFERRED = false,
    HELD_NO_MARK = false, NO_UNRELAYED_ALARM = false, MERGE_WAKES_ONLY = false, ANSWER_BEFORE_RELAY = false,
    REWAKE_NAMES_DUE = false, ASK_WAKE_EACH_CONVERSATION = false, STOP_EVERY_TURN = false,
    ALARMS = 0, K_AWAKE = -1, NO_ALARM_MARK = false, SDK_SKIPS_ALARM = false,
    ALARM_CAP = 0, ALARM_FAULT = "none",
    WAKE_WHILE_LIMITED = false, LIMIT_MARK_STAYS = false,
    TICK_WHILE_LIMITED = false, QUEUED = 0, HOST_PASS_WHILE_LIMITED = false, HOST_HOLD_STAYS = false,
    NEXTS = 0, NEXT_NO_CHECK = false, NEXT_EVERY_STOP = false,
    BHOLDS = 0, BACKLOG_NO_MARK = false, BACKLOG_EARLY = false, K_BACK = -1, BACKLOG_SUCCESS_ONLY = false,
    BACKLOG_AFTER_UNHOLD = false, MOVE_TO_SDK = false, BACKLOG_NO_REREAD = false,
    BACKLOG_REREAD_WOKEN_ONLY = false, BACKLOG_MARK_AT_SEE = false,
    QHOLDS = 2, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = true).*
}
