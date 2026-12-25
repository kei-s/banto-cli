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
// | (inside both) | deliver_inner: wait::share_wait_lock (held until the delivery ends), the reread (deliver::unsent: MessageState::Unread and was_sent), alarm::is_limited (Delivery::Limited: nothing is pushed while the mark is there), sdk::deliver with Passing { Passed, Kept }, send (after hc get and read, unsent once more right before the hc send), record_all |
// | WaitStart(r) | wait::wait: wait::begin_wait (src/wait.rs); while a delivery shares the wait lock it returns at once (Came::Sending) |
// | WaitTake(r) | wait::wait: take_unread (records sent), then the lock goes when wait returns |
// | WaitTimeout(r) | wait::wait at its limit: deliver::deliver_lock, take_unread, then drop(lock) |
// | DeliverEnd(r) | the end of a deliver_inner that pushed: its share of the wait lock (wait::SendHold) and the delivery lock go |
// | WaitUnblock(r) | (WAIT_ON_SEND only) a wait that waited at its start for a delivery that pushes begins once it ended |
// | WaitPrint(r) | workercmd::cmd_wait: message::inbox_peek and emit_reason (src/workercmd.rs); a worker's wait prints the Got line |
// | WaitMark(r) | workercmd::cmd_wait: message::inbox_mark -> mark_read (a lead's wait only) |
// | WaitDie(r) | the wait's process ends before it prints (stdout fails, the shell is killed) |
// | LandStart(r) | bnt land (src/cli/land.rs): it holds the wait lock while it runs, as a wait does |
// | LandAct(r) | bnt land acts on a report (verify, reviewer, merge, the integration verify, sync): it passes the report by its ID and leaves it unread; the integration verify and the VERIFY of sync run in a child |
// | LandDone(r) | bnt land: the child of the long step ends |
// | LandPoll(r) | (LAND_BLOCKS_ON_SYNC only) the land waits inside sync to its end and does not look at messages |
// | LandTake(r) | bnt land: a message that is not a report it passes returns it (take_unread; the child of a long step goes on) |
// | LandPr(r) | bnt land after the merge approval: a change of the PR its wait read (as wait --pr --message) starts a step (automerge enable, merge --to-base, sync of a behind PR, whose VERIFY runs in a child) |
// | LandEnd(r) | bnt land stops or ends (Stopped:, the final draft, after the merge, its limit or hold): take_unread, then it prints and marks as a lead's wait does |
// | Inbox(r) | bnt inbox: messageview::worker_inbox -> message::inbox_claim -> inbox_mark -> mark_read |
// | Withdraw(m) | message::withdraw -> withdraw_row -> set_withdrawn |
// | AgentStop(r) | hook::stop (src/hook.rs): blocks while unread and no wait lock; a lead with nothing unread whose last wait or land was killed (its span open, wait::last_span, and no wait lock) while its next step is the background wait or land (guide::lead_bg_cmd) is blocked once per span (hook::idle_without_wait); else the turn ends |
// | AgentStopAgain(r) | hook::stop in the turn after a block (stop_hook_active) with no newer unread: the turn ends with the messages unread, and deliver::hand_back makes the delivered ones undelivered again |
// | AgentTurn(r) | a turn the recipient starts by itself (a person types, a background task ends) |
// | HostPass(r) | the SDK host passes an input it kept at its idle (sdk-host/src/host.ts) |
// | AgentDie(r) | the recipient's terminal or host ends, or its agent quits and only the shell is left (deliver::send then finds no input box and sends nothing) |
// | DeliverSend(r) | SEND_GAP only: the hc send of a deliver_inner that only looked at the wait lock (the code before 20261203); REREAD_EARLY only: the hc send of a deliver_inner that read the messages again only before its hc get and read (the code before 20261208) |
// | DeadWaitFound(r) | deliver::hand_back_lost_waits (the watcher's redeliver_due, sdk tick): a recipient that is idle with sent messages unread and no wait gets them handed back |
// | TellDead(m) | deliver::stale_wake (the stale notice to the banto); for a sent message deliver::dead_sent |
// | TellCapped(m) | deliver::stale_wake for a message pushed deliver::REDELIVER_MAX times (deliver::Pending::capped; its own once-per-message mark) |
// | AgentBlock(r), AgentAsk(r), AgentLimit(r) | the agent waits for a permission (hc blocked; AgentAsk: with a hook that waits for the user's answer on the screen, spec/Perm.qnt) or hits its usage limit (hook::limited::record writes the mark; hc shows the terminal as waiting for input) |
// | Unblock(r), LimitLift(r) | a person answers the permission; the usage limit ends |
// | Alarm(r) | a status read shows that the agent is blocked (alarm::agent_blocked, agent-blocked) or limited (alarm::agent_limited, agent-limited, from the mark of hook::limited::record); for a permission prompt, hook::prompt::record posts one waking info to the banto (permnotice::post; its once-per-prompt mark), or permnotice::sweep does when the hook of the prompt was killed; nothing while that hook waits (perm::live) |
// | RowTell(r) | the hook of the prompt tells the banto once (hook/permission.rs with permnotice::due and permnotice::tell); it also sets the mark of hook::prompt::record |
// | RowEnds(r) | the hook of the prompt ends without an answer while the terminal still waits |
// | Resume(r) | the agent goes on after its usage limit ended: Claude Code's automatic continue, or a person who types to it (the environment, as BantoResume in spec/Wake.qnt); hook::limited::clear drops the mark on its next normal turn, and delivery holds nothing more |
// | PartyStop(p), PartyGone(p), PartyCall(p), PartyRun(p) | a worker or reviewer that a lead's wait watches: it stops (idle past the limit, a verdict, a refused step the gate now lets run), ends, has an event that needs no hand (an idle within a tool call, the end of its own verify, a gate step run again) or runs again (its next normal turn: hook::limited::clear drops its usage-limit mark) |
// | PartyDie(p) | the party's agent dies quietly while its terminal stays live (a restart with hc keep leaves only the shell): no Stop hook runs and hc keeps its last status word. The wait still sees it: hc::peer_of_terminal reads Peer::Dead from hc's foreground and the agent pid in the ledger (context::term_pid, hc::agent_dead), wait.rs peer_now asks hc when the pushed state is live but that pid is not alive, and wait::worker_stopped_since takes Dead as stopped now, like gone |
// | PartyAsk(p) | the party waits on a permission prompt that the user can answer on the screen: wait::wait does not return for it (perm::live_in), and the hook of the prompt tells the banto when nobody answers. When that hook goes and the terminal is still blocked, it is a stop (PartyStop) |
// | PartyLimit(p) | the party stops on its usage limit: hook::limited::record writes its mark (alarm::limited_key), and hc shows its terminal idle |
// | PartyGated(p) | the lead runs bnt worker again for an ended worker and the gate refuses it (workercmd.rs): wait::wait leaves that end to the gate (wait.rs stop_unseen, loadgate::pending_refusals) |
// | WaitStop(r) | wait::wait: Came::Stopped, Came::Limited, Came::Term and Came::Gate (a lead's wait returns for a party); the awaiting parties' usage-limit marks are read with them (wait::limited_marks, the mark of alarm::is_limited), and a party with the mark is told as limited (once per mark, wait::tell_limited, events op=limit-told), never as stopped |
// | ReadAsk(p), ReadAskNew(p), ReadAskEarly(p) | a lead's wait asks hc for a party's state (wait.rs peer_now: hc::get_state) while its events stream has no state for it, before or after the party stopped or ended, or before another read but answered after the stop (the two hc calls overlap); next and a delivery read the same way (guide.rs worker_peers, deliver.rs) |
// | ReadStore(p), ReadStoreNew(p) | it stores the answer with hc's time of the state as status_at (hc::get_state, known_at: finished_ms or status_ms, else the ask time; deliver::store_status -> context::set_status with StatusWrite::Changed): skipped when the stored status_at is not older |
// | LineWrite(p) | hc writes an events line with the party's state while it runs; the line may wait in the pipe of the watcher or of a lead's wait (hc.rs EventStream) |
// | LineStore(p) | the watcher or a lead's wait reads the line and stores it with the time of its state (hc.rs parse_event_line, known_at: hc's status_ms or finished_ms, context::AskedAt::of_hc; hook.rs mirror, wait.rs Pushed::take; the state of an event line comes from its type: finished and removed say the terminal ended): skipped when the stored status_at is not older |
// | EvDrop, EvBack | the hc events stream of a lead's wait drops (hc ended, no events, the heartbeat stopped: hc.rs EventStream::next gives Heard::Lost), or gives a state the stream cannot tie to a terminal name (an address that no snapshot or created line named: hc.rs EventStream::name; wait.rs Pushed::take clears its states), and comes back (the reconnect after hc::RECONNECT_WAIT with a new snapshot, or the next created line of the terminal); while it is down the wait asks hc (wait.rs peer_now, Pushed::state is None) |
//
// What the model leaves out, and why (also in the decision record):
// - deliver_inner is one step: its look at the wait lock and its push are one step. In the code the look takes a
//   shared flock on the wait lock (wait::share_wait_lock) and holds it until the delivery ends, so no wait starts
//   between the look and the push (docs/decisions/20261203-deliver-send-atomic.md); SEND_GAP puts back a look
//   without the hold, with the send in its own step (DeliverSend). A delivery that pushes keeps the recipient's
//   delivery lock and its share of the wait lock until DeliverEnd, because its push (an hc send) can take long;
//   deliveries meanwhile find the delivery lock held and do nothing (Busy), and a wait that starts meanwhile finds the
//   share and returns at once (WaitStart is not enabled: Came::Sending changes nothing here). So a wait at its limit
//   (WaitTimeout, one step) never meets a delivery that pushes; it takes the delivery lock, which only short holders
//   hold then.
// - The reread and the push are one step, but bnt inbox and a wait do not take the delivery lock. The code reads the
//   messages again right before each hc send, after its hc get and read (deliver::send), so a read that comes
//   during those calls is seen; what is left out is the time from that ledger read to hc typing the text, with no
//   other call between them (docs/decisions/20261208-redeliver-read-race.md). REREAD_EARLY puts back the reread
//   before the hc calls, with the send in its own step (DeliverSend).
// - One terminal per role and job (context::latest_term); two rows of one role come only from bnt dev bind.
// - bnt inbox prints what it marked in the same process run by the agent; its output reaching the agent is assumed.
// - A wait in the background is not killed while its agent is idle (BG_WAIT_DIES drops this assumption; then the
//   design finds the lost wait with DeadWaitFound, and MailBgWaitFound checks that the messages are still read).
// - A lead idle without a wait: the lead's next step is the background wait or land while a party it watches runs or
//   has a new stop or end (owesWait; bnt next reads more, such as the reports and the PR, which are not here). A span
//   starts when a wait or land takes the wait lock and ends when it returns (take: any return); a wait that dies
//   (WaitDie, AgentDie) leaves it open. The Stop hook notices a killed span at the end of the lead's turn (AgentStop);
//   a wait killed while the lead is idle is noticed at the end of the next turn, which Claude Code's task notice or a
//   person starts (AgentTurn, counted with MISS). A wait that returned is not told of (a land that stops at once would
//   loop) (docs/decisions/20261208-stop-hook-dead-wait.md).
// - The parties a lead's wait watches (P) are their own small state: a stop, an end, or an event that needs no hand.
//   Their terminals are not recipients here; the messages between them are the messages of R.
// - bnt land returns on a message only (LandTake, LandEnd): its own stops for a worker or reviewer are not modeled
//   here, so a party's stop stays new for the next wait. After the approval the PR is not modeled: a change of it may
//   come at any step (LandPr), and the land's stops for it (conflict, failed checks, hold) are LandEnd.
// - A blocked or limited agent does nothing until a person answers or the limit ends; STALLS bounds how often.
// - The alarm (Alarm, and TellDead for a message to a recipient that is gone) is abstract: one step, "the status
//   shows it", with no kind and no minutes (the code waits [limits] agent_blocked_min, or the stale minutes, first).
//   The clocks of DeadRecipientIsTold and StuckAgentToldWithinK count steps, not minutes, and follow message 1 for the
//   tell; they are on (K_TELL) only in MailStalls and the variants that break them, beside no other clock.
// - The agent-blocked alarm of a worker's BLOCKED or NEEDS_CONTEXT report is not here: such a worker is idle with its
//   question to the lead, a message of the lead (the model's agent is blocked only on a permission or its limit).
// - An agent that ends its turn past a Stop block without reading is AgentStopAgain, a step of the environment counted
//   with the turns of MISS; an agent may do it every time the bound allows.
// - When a handed back message is delivered again is time (the intervals of deliver::next_due, never at once on an idle
//   event: deliver::Pending::at_once): the model has no clock of minutes, so Redeliver may run at any step; the code
//   and tests/robust.rs keep the timing.
// - The push cap (PUSH_CAP, deliver::REDELIVER_MAX) counts pushes. The code counts the `sent` rows, which also come
//   from a wait that took the message, so it stops no later than the model. Redeliver stands for every path that
//   pushes on its own (they all ask deliver::next_due), so only it looks at the cap; the post's own delivery
//   (DeliverPost) does not: in the code it runs right after the post, but here it may come after redeliveries, so
//   PushesWithinCap allows the cap plus that one push.
// - Read and Done are one state, "read": mark_read of a kind that is done on read, mark_done (bnt done) and
//   mark_answered (bnt post answer) move a message that is no longer unread, and nothing here reads them apart.
// - The clock of UnreadReadWithinK follows message 1 only. The messages are alike until they are posted (their
//   recipient is chosen at init and they are posted in any order), so message 1 stands for any of them.
// - Two lead waits at once (a foreground and a background one) are one wait here: WaitStop returns for a party's stop
//   or end in one step and clears it. In the code each wait reads the stop, then writes the stop-told note in one
//   write transaction that reads it again (wait::tell_stop), and a wait that lost the note to the other one does not
//   return for the party's end as a change of its terminal either (Came::Term leaves an awaiting party's end to the
//   stop judgment); tests/worker.rs holds both waits between the read and the write (BANTO_DEV_WAIT_TELL_HOLD) to check
//   it (docs/decisions/20261204-two-lead-waits-tell-gone-once.md).
// - The stop judgment matches the stop-told note by the stop's time (terms.status_at). A second wait (or next, a
//   delivery, the watcher) may ask hc for a party's state and store the answer later (READS). An answer asked before
//   the party stopped or ended is old (ReadAsk, ReadStore); a second reader may ask after the stop while the old one
//   is still out (ReadAskNew, ReadStoreNew). Stored over the newer status, the old answer moves status_at, and the
//   next read stores the stop again with a new time, which the note no longer matches. Two hc calls may overlap: a
//   read asked before the old one may answer after the stop (ReadAskEarly), so the newer answer has the older ask
//   time. The code stores hc's time of the state and compares those ("state"), so an old answer never overwrites a
//   newer one, in whichever order they are asked or stored. "ask" stores and compares the ask times (the code before
//   docs/decisions/20261209-fix-flaky-lead-wait-test.md): right when the asks are in the order of the answers, but the
//   old answer of a later ask overwrites the stop of an earlier one. "write" compares the stored write time with the
//   ask (the first fix): an old answer stored first makes the newer one lose, and the stop is told with the old
//   answer's time. "wins" always overwrites (the code before either). In the broken variants the told stop looks new
//   again ("moved"). Asks and stores are inside the wait's poll, so they do not count on the clocks
//   (docs/decisions/20261204-two-lead-waits-tell-gone-once.md; tests/worker.rs holds waits before the ask and between
//   hc get and the store, BANTO_DEV_WAIT_ASK_HOLD and BANTO_DEV_WAIT_READ_HOLD).
// - The watcher stores hc's events lines the same way (LineWrite, LineStore). A line about the running party may wait
//   in the pipe until after the party stopped and another reader stored and told the stop. The code stores the line
//   with hc's time of its state, which is before the stop, so it loses ("ask"). "line" stores it with the time the
//   watcher read it (the code before docs/decisions/20261204-watcher-old-line-keeps-newer-status.md), which is after
//   the stop's store, so it overwrites it and the told stop looks new again ("moved"). A line shares the slot of an
//   answer (rd): one old answer or line per party at a time is enough to break the property (tests/robust.rs holds
//   the watcher's reader, BANTO_DEV_WATCH_LINE_HOLD). "ask" and "state" store a line alike.
// - A lead's wait learns a party's state from its hc events stream (a line wakes it at once) and, while the stream is
//   down or gave a state it could not tie to a name (EvDrop until EvBack), by asking hc once a poll (docs/decisions/20261206-wait-hc-events-push.md). The model
//   counts steps, not time, so both are the one step in which WaitStop sees the stop; the push only makes that step
//   come sooner in time (scripts/latency). PUSH_NO_FALLBACK drops the asks: a wait whose stream is down does not see
//   a stop whose line it had not read, and may end at its limit with the stop new.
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
  // the bound of WaitReturnsOnStop: the steps of the lead from a party's new stop or end to its wait's return
  const K_STOP: int
  // the bound of DeadRecipientIsTold and StuckAgentToldWithinK (steps); -1 turns both clocks off
  const K_TELL: int
  // The parties a lead's wait watches ("worker", "reviewer"; empty leaves them out) and how many events they may have
  const P: Set[str]
  const PARTY_EVENTS: int
  // How many times an agent may be blocked or limited in one run
  const STALLS: int
  // The most pushes of one message by redelivery (deliver::REDELIVER_MAX; the instances use a small value)
  const PUSH_CAP: int
  // the lead may run bnt land (a call counted with WAITS)
  const LAND: bool
  // the land runs the steps after the merge approval too (LandPr; docs/decisions/20261204-land-after-approval.md)
  const LAND_AFTER: bool
  // how many times the hc events stream of a lead's wait may drop in one run (EvDrop)
  const DROPS: int

  // Broken variants fixed in docs/decisions/20261203-deliver-send-atomic.md (spec/expect.txt, broken variants)
  // delivery only looks at the wait lock and does not hold it, and the hc send comes in a step of its own (the code
  // before that record)
  const SEND_GAP: bool
  // delivery to an SDK host does not look at the wait lock (the code before that record: waiting needed no conv)
  const SDK_IGNORES_WAIT: bool
  // Broken variant fixed in docs/decisions/20261208-redeliver-read-race.md (spec/expect.txt, broken variants)
  // delivery reads the messages again only before its hc calls (get, read), not right before the hc send: it holds the
  // delivery lock and its share of the wait lock from the look, and the hc send comes in a step of its own
  // (DeliverSend), after which a read by bnt inbox or a wait (they do not take the delivery lock) may come
  const REREAD_EARLY: bool

  // Broken variants fixed in docs/decisions/20261203-fix-today-lines.md (spec/expect.txt, broken variants)
  // the banto is told only of unread messages that were not sent (deliver::stale_due without deliver::dead_sent)
  const DEAD_SENT_SILENT: bool
  // nothing finds a background wait that was killed (deliver::hand_back_lost_waits finds it)
  const WAIT_DEATH_UNSEEN: bool
  // nothing tells the banto that an agent is blocked or limited (alarm::agent_blocked, alarm::agent_limited and
  // hook::limited do)
  const NO_BLOCKED_ALARM: bool
  // the lead's Stop does not look at whether the wait its next step needs runs (the code before
  // docs/decisions/20261208-stop-hook-dead-wait.md): a lead whose wait was killed stays idle and nobody notices
  const IDLE_UNSEEN: bool

  // Broken variants that were Today lines before their fix (spec/expect.txt, broken variants)
  // a lead's wait returns for a stopped worker only, not for a stopped reviewer (fixed when
  // wait::unreported_workers took in reviewers)
  const WAIT_WORKER_ONLY: bool
  // a lead's wait returns for an ended worker each time, also when it already returned for it or the gate holds its
  // relaunch (fixed when wait::wait began to record the stops it told, events op=stop-told, wait::stop_unseen)
  const STALE_GONE: bool
  // reads of a party's state that are stored later: "none" (left out), "state" (status_at is hc's time of the state,
  // and an answer is stored only over an older one: the code), "ask" (status_at is the ask time, and an answer is
  // stored only over an older ask: the code before docs/decisions/20261209-fix-flaky-lead-wait-test.md, a broken
  // variant), "write" (status_at is the write time, compared with the ask: a broken variant), "wins" (an answer is
  // always stored: the code before docs/decisions/20261204-two-lead-waits-tell-gone-once.md, a broken variant) or
  // "line" (as "ask", but the watcher's events line gets the time it was read: the code before
  // docs/decisions/20261204-watcher-old-line-keeps-newer-status.md, a broken variant)
  const READS: str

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
  // a wait takes only the unread messages that were not sent (it skips one a delivery sent and the agent has not read)
  const WAIT_SKIPS_SENT: bool
  // redelivery pushes a message again however often it was pushed (the code before
  // docs/decisions/20261203-redeliver-cap.md)
  const NO_CAP: bool
  // nothing tells the banto of a message that reached the push cap (that code before the same record)
  const NO_CAP_TELL: bool
  // delivery does not read the usage-limit mark: it sends to an agent stopped on its limit, which hc shows as waiting
  // for input (the code before docs/decisions/20261204-hold-delivery-while-limited.md)
  const SEND_WHILE_LIMITED: bool
  // the usage-limit mark stays after the agent's next normal turn (hook::limited::clear does not remove it), so
  // delivery holds its messages for good
  const MARK_STAYS: bool
  // a lead's wait does not read the usage-limit mark of a party: it tells a party stopped on its usage limit as stopped
  // without a report (hc shows it idle), and the lead starts it again (the code before
  // docs/decisions/20261204-wait-reads-limited-mark.md)
  const WAIT_IGNORES_LIMIT: bool
  // the permission prompt notice does not look at its mark: the hook tells the banto every time it runs for one stall
  // (hook::prompt::record without names::AGENT_PROMPT_META)
  const TELL_NO_MARK: bool
  // the permission prompt notice does not give way to the hook of the prompt that waits for the user's answer
  // (hook::prompt::record without perm::live): both tell the banto
  const NOTIFY_BESIDE_ROW: bool
  // a lead's wait returns for an event of a party that needs no hand (an idle within a tool call, the end of the
  // worker's own verify, a gate step run again)
  const IDLE_IN_CALL: bool
  // a lead's wait returns for a blocked party whose prompt the user can answer on the screen (wait::wait without
  // perm::live_in)
  const ASK_RETURNS: bool
  // the land waits for the VERIFY of sync in its own process, to its end, without looking at messages (a land command)
  const LAND_BLOCKS_ON_SYNC: bool
  // the land marks a report read when it acts on it, before it prints it (a land command)
  const LAND_MARKS_EARLY: bool
  // after the approval, the land waits for the PR and runs its steps without looking at messages (a wait --pr without
  // --message)
  const LAND_PR_BLOCKS: bool
  // a wait that starts while a delivery pushes waits for that delivery to end before it begins (instead of returning
  // at once; like a wait at its limit before docs/decisions/20261202-timed-out-wait-delivery-lock.md)
  const WAIT_ON_SEND: bool
  // a lead's wait trusts its hc events stream alone: while the stream is down it does not ask hc, so it does not see
  // a stop or end whose line it had not read (docs/decisions/20261206-wait-hc-events-push.md)
  const PUSH_NO_FALLBACK: bool
  // a lead's wait trusts hc's status word only: a party whose agent died quietly (PartyDie) still shows its last word
  // (working, or none with no Stop hook), so the wait never sees it (the code before
  // docs/decisions/20261208-detect-dead-agent.md)
  const QUIET_DEATH_UNSEEN: bool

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
  // the recipient's agent: "idle", "working", "blocked" (waits for a permission), "limited" (at its usage limit),
  // "lifted" (the limit ended, not started again) or "gone"; its surface "term" or "sdk" (chosen at init)
  var agent: str -> str
  var surf: str -> str
  // the SDK host holds an input it has not passed yet (Kept)
  var hostq: str -> bool
  // the recipient's wait: "none", "loop" (waiting), "seen", "reread" and "blocked" (only in the broken variants
  // SLOW_WAIT, UNLOCK_BEFORE_REREAD and WAIT_ON_SEND; "blocked" waits at its start), "land" (a lead's bnt land runs), "got" (returned with
  // messages, not printed), "shown" (a lead's wait printed the bodies, not marked)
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
  // history: a push included a message that was read before it (by bnt inbox or a wait)
  var pushedRead: bool
  // history: a push to an SDK host while the recipient's wait was waiting
  var sdkInWait: bool
  // history: a push (an hc send or an SDK input) to an agent stopped on its usage limit
  var pushedLimited: bool
  // the usage-limit mark of the agent (meta names::AGENT_LIMITED_META: hook::limited::record writes it,
  // hook::limited::clear removes it on the next normal turn)
  var marked: str -> bool
  // SEND_GAP and REREAD_EARLY only: the messages a delivery looked at and will send, without a look at the wait lock
  // or at the messages again
  var gap: str -> Set[int]
  // a delivery that pushed to the recipient still holds its delivery lock and its share of the wait lock (its push
  // runs)
  var sending: str -> bool
  // history: a wait that waited for a delivery that pushes
  var waitedOnSend: bool
  // the banto was told of the unread message to a recipient that is gone
  var told: int -> bool
  // the banto was told that the message reached the push cap unread (deliver::stale_wake, names::CAPPED_WOKEN_META)
  var capTold: int -> bool
  // the banto was told that the agent is blocked or limited; how many stalls so far
  var alarmed: str -> bool
  var stalls: int
  // how often the banto was told of the agent's stall since it last moved on (hook::prompt::record)
  var tells: str -> int
  // the hook of the agent's permission prompt waits for the user's answer on the screen (its row in perms is open):
  // "none" (no row, or its hook is gone), "open", or "told" (it told the banto)
  var prow: str -> str
  // the parties a lead's wait watches: "run", "call" (an event that needs no hand), "ask" (blocked on a prompt that the
  // user can answer on the screen), "stop" or "gone"; a stop or end the
  // lead's wait has not returned for yet; how many party events so far
  var pst: str -> str
  var pnew: str -> bool
  // the reads of party p's state that are out: "none", "asked" (asked, not stored), "old" (the party stopped or ended
  // after the ask), "oldnew" (that, and a second read asked after the stop), "new" (only the second read), "early"
  // (an old answer, and the stop's answer of a read asked before it), "earlyold" (the stop of that early read stored,
  // the old answer still out), "line" (an
  // events line of the running party not stored yet), "lineold" (the party stopped or ended after the line), or "moved"
  // (a broken variant stored an old answer or line so that the told stop's time moves)
  var rd: str -> str
  var partyEvents: int
  // the usage-limit mark of party p (meta names::AGENT_LIMITED_META: hook::limited::record writes it when the party
  // stops on its limit, hook::limited::clear removes it on its next normal turn)
  var plim: str -> bool
  // history: a lead's wait told a party with the usage-limit mark as stopped
  var limitStopped: bool
  // history: a lead's wait ended at its limit while a stop was new; a lead's wait returned for no new stop; a wait
  // returned while it left out a message that was unread
  var missedStop: bool
  var oldReturn: bool
  var waitSkipped: bool
  // steps message 1 has been unread with its recipient alive; steps a wait has waited with a message unread; steps a
  // lead's wait has waited with a party's stop or end new
  var age: int
  var wage: str -> int
  var sage: int
  // steps message 1 has been unread to a recipient that is gone, the banto not told; steps an agent has been blocked or
  // limited with a message unread, not alarmed
  var tellAge: int
  var stuckAge: str -> int
  // the hc events stream of a lead's wait is live (false: dropped, not reconnected yet); how many drops so far
  var ev: bool
  var drops: int
  // the last wait span of r (wait::last_span): "none" (no wait ever took the wait lock), "open" (a wait or land took it
  // and did not return: it runs, or it was killed when the lock is free) or "ended" (it returned); the lead's Stop told
  // it of the killed wait of this span; a turn of the lead ended after its wait was killed while its next step needs
  // one, untold (ghost)
  var wspan: str -> str
  var nudged: str -> bool
  var silentIdle: bool

  pure val States = Set("none", "unread", "read", "withdrawn")
  pure val Agents = Set("idle", "working", "blocked", "limited", "lifted", "gone")
  // an agent that stopped inside its turn: it waits for a permission, or for its usage limit to end or for a start
  pure val Stalled = Set("blocked", "limited", "lifted")
  // an agent stopped on its usage limit, before its next normal turn (hc shows its terminal as waiting for input)
  pure val Limited = Set("limited", "lifted")
  pure val Phases = Set("none", "loop", "seen", "reread", "blocked", "land", "got", "shown")
  // the phases that hold the wait lock and return on a message
  pure val Waiting = Set("loop", "seen", "land")
  pure val PartyStates = Set("run", "call", "ask", "stop", "gone", "dead")
  pure val ReadStates = Set("none", "asked", "old", "oldnew", "new", "early", "earlyold", "line", "lineold", "moved")

  def unreadTo(r: str): Set[int] = M.filter(m => rcpt.get(m) == r and st.get(m) == "unread")
  // the unread messages that make r's wait return: all of them, but a land passes the reports
  def wanted(r: str): Set[int] = if (wph.get(r) == "land") unreadTo(r).filter(m => not(rep.get(m))) else unreadTo(r)
  // the unread reports a land has not acted on yet
  def toAct(r: str): Set[int] = unreadTo(r).filter(m => rep.get(m) and not(wset.get(r).contains(m)))
  def alive(r: str): bool = agent.get(r) != "gone"
  // the agent is in a turn: it works, or it stopped inside the turn
  def inTurn(r: str): bool = agent.get(r) == "working" or Stalled.contains(agent.get(r))
  // the recipient's wait is waiting for messages
  def waitWaits(r: str): bool = Set("loop", "seen", "reread", "blocked", "land").contains(wph.get(r))
  // the wait lock keeps delivery off: for a terminal, and for an SDK host too (not under SDK_IGNORES_WAIT)
  def waitHolds(r: str): bool = wlock.get(r) and (surf.get(r) == "term" or not(SDK_IGNORES_WAIT))
  // hc shows r as waiting for input: idle, or stopped on its usage limit
  def looksIdle(r: str): bool = agent.get(r) == "idle" or Limited.contains(agent.get(r))
  // delivery holds r: the usage-limit mark is there (alarm::is_limited; not under SEND_WHILE_LIMITED)
  def held(r: str): bool = marked.get(r) and not(SEND_WHILE_LIMITED)
  // a delivery to r would push now: hc shows it waiting for input, no mark holds it, no wait holds it, and an idle
  // terminal is sent to
  def canPush(r: str): bool = looksIdle(r) and not(held(r)) and not(waitHolds(r))
    and (surf.get(r) == "sdk" or not(LATE_SEND))
  // the unread messages a wait takes (all of them; WAIT_SKIPS_SENT leaves out the sent ones)
  def waitSees(r: str): Set[int] = unreadTo(r).filter(m => not(WAIT_SKIPS_SENT) or not(sent.get(m)))
  // the unread messages that were sent to an idle recipient with no wait and no host queue (a lost wait had them)
  def lostWait(r: str): Set[int] =
    if (agent.get(r) == "idle" and wph.get(r) == "none" and not(hostq.get(r)) and gap.get(r) == Set())
      unreadTo(r).filter(m => sent.get(m))
    else Set()
  // the banto may be told of message m: unread, its recipient gone, not told yet
  def tellable(m: int): bool = deadUntold(m) and (not(DEAD_SENT_SILENT) or not(sent.get(m)))
  // message m is unread to a recipient that is gone, and the banto was not told
  def deadUntold(m: int): bool = st.get(m) == "unread" and not(alive(rcpt.get(m))) and not(told.get(m))
  // message m reached the push cap and is undelivered: unread, not sent, pushed PUSH_CAP times (deliver::Pending::capped)
  def capped(m: int): bool = st.get(m) == "unread" and not(sent.get(m)) and pushes.get(m) >= PUSH_CAP
  // the banto may be told that message m reached the push cap: not told yet (not under NO_CAP_TELL)
  def capTellable(m: int): bool = capped(m) and not(capTold.get(m)) and not(NO_CAP_TELL)
  // redelivery may push message m: below the push cap (deliver::next_due is None past it; any count under NO_CAP)
  def belowCap(m: int): bool = NO_CAP or pushes.get(m) < PUSH_CAP
  // agent r is blocked or limited with a message unread, and the banto was not told
  def stuckUntold(r: str): bool = Stalled.contains(agent.get(r)) and unreadTo(r) != Set() and not(alarmed.get(r))
  // a lead's wait sees party p: a new stop or end (WAIT_WORKER_ONLY: of the worker only; an end is told once per
  // launch, wait::stop_unseen), an old end or one whose relaunch the gate holds (STALE_GONE), an event that needs no
  // hand (IDLE_IN_CALL)
  def watches(r: str): bool = r == "lead"
  // the lead's next step is the background wait or land (guide::lead_bg_cmd): a party it watches runs, or its stop or
  // end is new
  def owesWait(r: str): bool = watches(r) and P.exists(p => Set("run", "call", "ask").contains(pst.get(p)) or pnew.get(p))
  // r's last wait was killed (its span is open and no wait holds the lock) while its next step needs one
  def killedOwed(r: str): bool = owesWait(r) and wspan.get(r) == "open" and not(wlock.get(r))
  // (PUSH_NO_FALLBACK: nothing while its events stream is down)
  def sees(p: str): bool = (ev or not(PUSH_NO_FALLBACK)) and (
    (pnew.get(p) and (p == "worker" or not(WAIT_WORKER_ONLY)) and not(QUIET_DEATH_UNSEEN and pst.get(p) == "dead"))
    or (STALE_GONE and p == "worker" and pst.get(p) == "gone")
    or (IDLE_IN_CALL and pst.get(p) == "call")
    or (ASK_RETURNS and pst.get(p) == "ask")
    or (rd.get(p) == "moved" and Set("stop", "gone", "dead").contains(pst.get(p))))

  action keepMsgs = all { st' = st, inCtx' = inCtx }
  action keepWait = all { wph' = wph, wset' = wset, wlock' = wlock, waits' = waits, lsync' = lsync }
  action keepSend = all { sending' = sending, waitedOnSend' = waitedOnSend }
  action keepPush = all {
    sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait,
    pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead, pushedLimited' = pushedLimited, sdkInWait' = sdkInWait, gap' = gap, keepSend,
  }
  action keepIdle = all { wspan' = wspan, nudged' = nudged, silentIdle' = silentIdle }
  action keepCounts = all { deaths' = deaths, turns' = turns, keepIdle }
  action keepParty = all {
    pst' = pst, pnew' = pnew, rd' = rd, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
  }
  action keepOther = all {
    told' = told, capTold' = capTold, alarmed' = alarmed, tells' = tells, prow' = prow, stalls' = stalls,
    marked' = marked, waitSkipped' = waitSkipped,
  }

  // ---- delivery: deliver_inner for recipient r and the given messages, in one step ----
  // the push of messages s to r (an hc send, or an SDK input that is Passed or Kept); a delivery that pushes keeps the
  // delivery lock until DeliverEnd
  action pushTo(r: str, s: Set[int], push: bool, keptNow: bool): bool = all {
    sent' = M.mapBy(m => sent.get(m) or (push and s.contains(m) and not(keptNow and KEPT_DEFERRED))),
    pushes' = M.mapBy(m => if (push and s.contains(m)) pushes.get(m) + 1 else pushes.get(m)),
    backs' = backs,
    // a push to an agent stopped on its limit does not move it (its next turn would hit the limit again)
    agent' = if (push and not(keptNow) and agent.get(r) == "idle") agent.set(r, "working") else agent,
    hostq' = if (keptNow) hostq.set(r, true) else hostq,
    sendInWait' = (sendInWait or (push and surf.get(r) == "term" and waitWaits(r))),
    sdkInWait' = (sdkInWait or (push and surf.get(r) == "sdk" and waitWaits(r))),
    pushedWithdrawn' = (pushedWithdrawn or (push and s.exists(m => st.get(m) == "withdrawn"))),
    pushedRead' = (pushedRead or (push and s.exists(m => st.get(m) == "read"))),
    pushedLimited' = (pushedLimited or (push and Limited.contains(agent.get(r)))),
    sending' = if (push) sending.set(r, true) else sending,
    waitedOnSend' = waitedOnSend,
  }

  action deliverInner(r: str, ids: Set[int]): bool = {
    // the reread: drop what was read, withdrawn or sent meanwhile
    val s = if (DELIVER_NO_REREAD) ids.filter(m => st.get(m) != "none")
            else ids.filter(m => st.get(m) == "unread" and not(sent.get(m)))
    // a split send still open, or a delivery that pushes, holds the delivery lock: this delivery is Busy
    val push = s != Set() and alive(r) and gap.get(r) == Set() and not(sending.get(r)) and canPush(r)
    // a push to an SDK host: Passed (the agent starts at once) or Kept (the host passes it at its idle)
    nondet kept = Set(false, true).oneOf()
    val keptNow = push and surf.get(r) == "sdk" and kept
    if (push and (SEND_GAP or REREAD_EARLY) and surf.get(r) == "term") all {
      gap' = gap.set(r, s),
      sent' = sent, pushes' = pushes, backs' = backs, agent' = agent, hostq' = hostq, sendInWait' = sendInWait,
      sdkInWait' = sdkInWait, pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead, pushedLimited' = pushedLimited,
      // REREAD_EARLY holds the delivery lock and its share of the wait lock from the look (SEND_GAP does not)
      sending' = if (REREAD_EARLY) sending.set(r, true) else sending, waitedOnSend' = waitedOnSend,
    } else all {
      gap' = gap,
      pushTo(r, s, push, keptNow),
    }
  }

  // ---- actions ----
  action Post(m: int): bool = all {
    st.get(m) == "none",
    st' = st.set(m, "unread"),
    pend' = pend.set(m, true),
    inCtx' = inCtx, agent' = agent,
    keepWait, keepPush, keepCounts, keepParty, keepOther,
  }

  action DeliverPost(m: int): bool = all {
    pend.get(m),
    pend' = pend.set(m, false),
    deliverInner(rcpt.get(m), Set(m)),
    keepMsgs, keepWait, keepCounts, keepParty, keepOther,
  }

  // SEND_GAP and REREAD_EARLY only: the hc send after the look, with no look at the wait lock or the messages again
  action DeliverSend(r: str): bool = all {
    gap.get(r) != Set(),
    gap' = gap.set(r, Set()),
    pushTo(r, gap.get(r), alive(r), false),
    pend' = pend, keepMsgs, keepWait, keepCounts, keepParty, keepOther,
  }

  // a redelivery that can change something: the recipient is idle (the watcher on an idle event, the SDK host's idle)
  // and has a message that is unread, not sent and below the push cap, no wait holds it, and a delivery would send to
  // it (not under LATE_SEND)
  action Redeliver(r: str): bool = {
    val ids = unreadTo(r).filter(m => not(sent.get(m)) and belowCap(m))
    all {
      ids != Set(),
      canPush(r),
      gap.get(r) == Set(),
      not(sending.get(r)),
      deliverInner(r, ids),
      pend' = pend,
      keepMsgs, keepWait, keepCounts, keepParty, keepOther,
    }
  }

  // a background wait that was killed (deliver::hand_back_lost_waits): a recipient that is idle
  // with sent messages unread, no wait and no host queue gets them handed back, so a redelivery reaches them
  action DeadWaitFound(r: str): bool = {
    val lost = lostWait(r)
    all {
      not(WAIT_DEATH_UNSEEN),
      lost != Set(),
      sent' = M.mapBy(m => sent.get(m) and not(lost.contains(m))),
      backs' = M.mapBy(m => if (lost.contains(m)) backs.get(m) + 1 else backs.get(m)),
      pushes' = pushes, hostq' = hostq, sendInWait' = sendInWait, sdkInWait' = sdkInWait,
      pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead, pushedLimited' = pushedLimited, gap' = gap, keepSend,
      keepMsgs, keepWait, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
    }
  }

  // a delivery that pushes shares the wait lock until it ends: a wait that starts meanwhile returns at once
  // (Came::Sending; a step that changes nothing, so it is left out), or under WAIT_ON_SEND waits for it ("blocked")
  action WaitStart(r: str): bool = all {
    agent.get(r) == "working",
    wph.get(r) == "none",
    not(wlock.get(r)),
    waits < WAITS,
    not(sending.get(r)) or WAIT_ON_SEND,
    wph' = wph.set(r, if (sending.get(r)) "blocked" else "loop"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, true),
    waits' = waits + 1,
    lsync' = lsync,
    waitedOnSend' = (waitedOnSend or sending.get(r)),
    sending' = sending,
    sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait,
    pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead, pushedLimited' = pushedLimited, sdkInWait' = sdkInWait, gap' = gap,
    // the wait takes the wait lock: a new wait span
    deaths' = deaths, turns' = turns, wspan' = wspan.set(r, "open"), nudged' = nudged.set(r, false),
    silentIdle' = silentIdle,
    keepMsgs, keepParty, keepOther,
    agent' = agent, pend' = pend,
  }

  // take_unread: the messages u, recorded as sent; wait returns and its lock goes. how: "msg" (it returns for messages),
  // "limit" (at its limit) or "stop" (for a party). At its limit or for a party, a
  // lead's wait reports the parties it sees, and they are no longer new
  action take(r: str, u: Set[int], how: str): bool = all {
    sent' = M.mapBy(m => sent.get(m) or u.contains(m)),
    st' = if (READ_BEFORE_PRINT and r == "lead") M.mapBy(m => if (u.contains(m)) "read" else st.get(m)) else st,
    wph' = wph.set(r, if (u == Set()) "none" else "got"),
    wset' = wset.set(r, u),
    wlock' = wlock.set(r, false),
    lsync' = lsync.set(r, false),
    // a wait that returns with nothing: its Bash call ends, so a background wait's agent gets a turn too
    agent' = if (agent.get(r) == "idle") agent.set(r, "working") else agent,
    inCtx' = inCtx,
    pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead,
    pushedLimited' = pushedLimited,
    sdkInWait' = sdkInWait, gap' = gap, keepSend,
    // any return ends the span
    waits' = waits, pend' = pend, deaths' = deaths, turns' = turns, wspan' = wspan.set(r, "ended"), nudged' = nudged,
    silentIdle' = silentIdle,
    told' = told, capTold' = capTold, alarmed' = alarmed, tells' = tells, prow' = prow, stalls' = stalls, marked' = marked,
    waitSkipped' = (waitSkipped or unreadTo(r).exists(m => not(u.contains(m)))),
    pst' = pst, rd' = rd, partyEvents' = partyEvents, plim' = plim,
    if (how != "msg" and watches(r)) all {
      pnew' = P.mapBy(p => pnew.get(p) and not(sees(p))),
      missedStop' = (missedStop or P.exists(p => pnew.get(p) and not(sees(p)))),
      oldReturn' = (oldReturn or (how == "stop" and not(P.exists(p => pnew.get(p) and sees(p))))),
      // a party it sees with the mark is told as limited (Came::Limited); WAIT_IGNORES_LIMIT tells it as stopped
      limitStopped' = (limitStopped or (WAIT_IGNORES_LIMIT and P.exists(p => sees(p) and plim.get(p)))),
    } else all { pnew' = pnew, missedStop' = missedStop, oldReturn' = oldReturn, limitStopped' = limitStopped },
  }

  action WaitTake(r: str): bool = all {
    (wph.get(r) == "loop" and not(SLOW_WAIT)) or wph.get(r) == "seen",
    waitSees(r) != Set(),
    take(r, waitSees(r), "msg"),
  }

  // SLOW_WAIT only: the poll that sees a message does not return yet
  action WaitSee(r: str): bool = all {
    SLOW_WAIT,
    wph.get(r) == "loop",
    unreadTo(r) != Set(),
    wph' = wph.set(r, "seen"),
    wset' = wset, wlock' = wlock, waits' = waits, lsync' = lsync,
    keepMsgs, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // the wait at its limit: inside the delivery lock (so not while a split send or a push holds it) it reads once more,
  // records, then lets the wait lock go. A delivery that pushes shares the wait lock, so none runs while this wait
  // holds it (only under SDK_IGNORES_WAIT)
  action WaitTimeout(r: str): bool = all {
    (wph.get(r) == "loop" and (not(SLOW_WAIT) or unreadTo(r) == Set())) or wph.get(r) == "seen",
    gap.get(r) == Set(),
    not(sending.get(r)),
    if (UNLOCK_BEFORE_REREAD) all {
      wph' = wph.set(r, "reread"),
      wlock' = wlock.set(r, false),
      wset' = wset, waits' = waits, lsync' = lsync,
      keepMsgs, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
    } else take(r, waitSees(r), "limit"),
  }

  // WAIT_ON_SEND only: the delivery that pushed ended, and the wait that waited for it at its start begins
  action WaitUnblock(r: str): bool = all {
    wph.get(r) == "blocked",
    not(sending.get(r)),
    wph' = wph.set(r, "loop"),
    wset' = wset, wlock' = wlock, waits' = waits, lsync' = lsync,
    keepMsgs, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // the delivery that pushed ends and lets its share of the wait lock and the delivery lock go
  action DeliverEnd(r: str): bool = all {
    sending.get(r),
    gap.get(r) == Set(),
    sending' = sending.set(r, false),
    waitedOnSend' = waitedOnSend,
    sent' = sent, pushes' = pushes, backs' = backs, hostq' = hostq, sendInWait' = sendInWait,
    pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead, pushedLimited' = pushedLimited, sdkInWait' = sdkInWait, gap' = gap,
    keepMsgs, keepWait, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  action WaitReread(r: str): bool = all {
    wph.get(r) == "reread",
    take(r, waitSees(r), "limit"),
  }

  // a lead's wait returns for a party it sees (messages come first: none is unread for it)
  action WaitStop(r: str): bool = all {
    watches(r),
    wph.get(r) == "loop",
    waitSees(r) == Set(),
    P.exists(p => sees(p)),
    take(r, Set(), "stop"),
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
    st' = st, wlock' = wlock, waits' = waits, lsync' = lsync, keepPush, keepCounts, keepParty, keepOther, pend' = pend,
  }

  // inbox_mark: the shown messages that are still unread become read (or done by kind)
  action WaitMark(r: str): bool = all {
    wph.get(r) == "shown",
    st' = M.mapBy(m => if (wset.get(r).contains(m) and st.get(m) == "unread") "read" else st.get(m)),
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    inCtx' = inCtx, wlock' = wlock, waits' = waits, lsync' = lsync, agent' = agent, keepPush, keepCounts, keepParty,
    keepOther, pend' = pend,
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
    keepMsgs, keepPush, keepParty, keepOther, keepIdle, agent' = agent, pend' = pend,
  }

  // ---- bnt land (a lead's): it holds the wait lock, acts on the reports and returns on any other message ----
  // like WaitStart, it does not get the wait lock while a delivery that pushes shares it
  action LandStart(r: str): bool = all {
    LAND,
    r == "lead",
    agent.get(r) == "working",
    wph.get(r) == "none",
    not(wlock.get(r)),
    not(sending.get(r)),
    waits < WAITS,
    wph' = wph.set(r, "land"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, true),
    waits' = waits + 1,
    lsync' = lsync.set(r, false),
    // the land takes the wait lock: a new wait span
    deaths' = deaths, turns' = turns, wspan' = wspan.set(r, "open"), nudged' = nudged.set(r, false),
    silentIdle' = silentIdle,
    keepMsgs, keepPush, keepParty, keepOther,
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
    keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // after the merge approval: the PR changed (its wait reads the PR and the messages each poll), and the land runs the
  // step for it; sync of a behind PR runs its VERIFY in a child. A message it does not pass comes first (LandTake),
  // unless LAND_PR_BLOCKS
  action LandPr(r: str): bool = all {
    LAND_AFTER,
    wph.get(r) == "land",
    not(lsync.get(r)),
    wanted(r) == Set() or LAND_PR_BLOCKS,
    lsync' = lsync.set(r, true),
    wph' = wph, wset' = wset, wlock' = wlock, waits' = waits,
    keepMsgs, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // the child of the long step ends (the land looks at it and at the messages each poll: a message comes first)
  action LandDone(r: str): bool = all {
    wph.get(r) == "land",
    lsync.get(r),
    wanted(r) == Set() or LAND_BLOCKS_ON_SYNC or LAND_PR_BLOCKS,
    lsync' = lsync.set(r, false),
    wph' = wph, wset' = wset, wlock' = wlock, waits' = waits,
    keepMsgs, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // LAND_BLOCKS_ON_SYNC only: one more poll of the VERIFY of sync, inside the land, that does not look at messages
  action LandPoll(r: str): bool = all {
    LAND_BLOCKS_ON_SYNC,
    wph.get(r) == "land",
    lsync.get(r),
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // a message it does not pass returns the land (the child of a long step goes on; the next land picks it up)
  action LandTake(r: str): bool = all {
    wph.get(r) == "land",
    not(LAND_BLOCKS_ON_SYNC and lsync.get(r)),
    wanted(r) != Set(),
    take(r, waitSees(r), "msg"),
  }

  // the land stops or ends with no long step running: it returns with the unread messages, the reports among them
  action LandEnd(r: str): bool = all {
    wph.get(r) == "land",
    not(lsync.get(r)),
    take(r, waitSees(r), "msg"),
  }

  action Inbox(r: str): bool = all {
    agent.get(r) == "working",
    unreadTo(r) != Set(),
    st' = M.mapBy(m => if (unreadTo(r).contains(m)) "read" else st.get(m)),
    inCtx' = M.mapBy(m => inCtx.get(m) or unreadTo(r).contains(m)),
    agent' = agent, keepWait, keepPush, keepCounts, keepParty, keepOther, pend' = pend,
  }

  action Withdraw(m: int): bool = all {
    Set("unread", "read").contains(st.get(m)),
    st' = st.set(m, "withdrawn"),
    inCtx' = inCtx, agent' = agent, keepWait, keepPush, keepCounts, keepParty, keepOther, pend' = pend,
  }

  // the banto is told of an unread message to a recipient that is gone (the stale notice; it names a sent message too)
  action TellDead(m: int): bool = all {
    tellable(m),
    told' = told.set(m, true),
    capTold' = capTold, alarmed' = alarmed, tells' = tells, prow' = prow, stalls' = stalls,
    marked' = marked, waitSkipped' = waitSkipped,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, agent' = agent, pend' = pend,
  }

  // the banto is told once that a message reached the push cap unread (the stale notice with its own mark)
  action TellCapped(m: int): bool = all {
    capTellable(m),
    capTold' = capTold.set(m, true),
    told' = told, alarmed' = alarmed, tells' = tells, prow' = prow, stalls' = stalls, marked' = marked, waitSkipped' = waitSkipped,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, agent' = agent, pend' = pend,
  }

  // the Stop hook: it blocks while a message is unread and no wait holds the lock; a lead whose wait was killed while
  // its next step needs one is blocked once per span (the turn goes on: it may start the wait); else the turn ends
  action AgentStop(r: str): bool = {
    val nudge = killedOwed(r) and not(nudged.get(r)) and not(IDLE_UNSEEN)
    // the state after the step: the ghost reads where the lead ends up, not the choice above
    val ag = if (nudge) agent else agent.set(r, "idle")
    val nudgedNext = if (nudge) nudged.set(r, true) else nudged
    all {
      agent.get(r) == "working",
      unreadTo(r) == Set() or wlock.get(r),
      agent' = ag,
      nudged' = nudgedNext,
      wspan' = wspan,
      silentIdle' = (silentIdle or (ag.get(r) == "idle" and killedOwed(r) and not(nudgedNext.get(r)))),
      deaths' = deaths, turns' = turns,
      keepMsgs, keepWait, keepPush, keepParty, keepOther, pend' = pend,
    }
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
      keepIdle,
      agent' = agent.set(r, "idle"),
      sent' = M.mapBy(m => sent.get(m) and not(back.contains(m))),
      backs' = M.mapBy(m => if (back.contains(m)) backs.get(m) + 1 else backs.get(m)),
      pushes' = pushes, hostq' = hostq, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead,
      pushedLimited' = pushedLimited,
      sdkInWait' = sdkInWait, gap' = gap, keepSend,
      keepMsgs, keepWait, keepParty, keepOther, pend' = pend,
    }
  }

  action AgentTurn(r: str): bool = all {
    agent.get(r) == "idle",
    turns < MISS,
    turns' = turns + 1,
    agent' = agent.set(r, "working"),
    deaths' = deaths,
    keepMsgs, keepWait, keepPush, keepParty, keepOther, keepIdle, pend' = pend,
  }

  action HostPass(r: str): bool = all {
    hostq.get(r),
    agent.get(r) == "idle",
    hostq' = hostq.set(r, false),
    agent' = agent.set(r, "working"),
    sent' = sent, pushes' = pushes, backs' = backs, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead,
    pushedLimited' = pushedLimited,
    sdkInWait' = sdkInWait, gap' = gap, keepSend,
    keepMsgs, keepWait, keepCounts, keepParty, keepOther, pend' = pend,
  }

  // a process that ends takes its wait with it (the wait lock is a flock) and the host's queue
  action AgentDie(r: str): bool = all {
    alive(r),
    deaths < DEATHS,
    deaths' = deaths + 1,
    keepIdle,
    agent' = agent.set(r, "gone"),
    hostq' = hostq.set(r, false),
    wph' = wph.set(r, "none"),
    wset' = wset.set(r, Set()),
    wlock' = wlock.set(r, false),
    lsync' = lsync.set(r, false),
    waits' = waits, turns' = turns,
    sent' = sent, pushes' = pushes, backs' = backs, sendInWait' = sendInWait, pushedWithdrawn' = pushedWithdrawn, pushedRead' = pushedRead,
    pushedLimited' = pushedLimited,
    sdkInWait' = sdkInWait, gap' = gap, keepSend,
    keepMsgs, keepParty, keepOther, pend' = pend,
  }

  // ---- an agent that stops inside its turn: blocked (a permission) or limited (its usage limit) ----
  // row: "open" when the hook of the prompt waits for an answer on the screen
  action stall(r: str, goal: str, row: str): bool = all {
    agent.get(r) == "working",
    wph.get(r) == "none",
    stalls < STALLS,
    stalls' = stalls + 1,
    agent' = agent.set(r, goal),
    marked' = if (goal == "limited") marked.set(r, true) else marked,
    told' = told, capTold' = capTold, alarmed' = alarmed, tells' = tells, prow' = prow.set(r, row), waitSkipped' = waitSkipped,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, pend' = pend,
  }
  action AgentBlock(r: str): bool = stall(r, "blocked", "none")
  action AgentAsk(r: str): bool = stall(r, "blocked", "open")
  action AgentLimit(r: str): bool = stall(r, "limited", "none")

  // the agent moves on: from "from" to "goal"; when it works again, the alarm is over
  action moveOn(r: str, from: str, goal: str): bool = all {
    agent.get(r) == from,
    agent' = agent.set(r, goal),
    alarmed' = if (goal == "working") alarmed.set(r, false) else alarmed,
    tells' = tells.set(r, 0), prow' = prow.set(r, "none"),
    // the next normal turn after the limit clears the mark (hook::limited::clear)
    marked' = if (from == "lifted" and not(MARK_STAYS)) marked.set(r, false) else marked,
    told' = told, capTold' = capTold, stalls' = stalls, waitSkipped' = waitSkipped,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, pend' = pend,
  }
  // a person answers the permission (the environment)
  action Unblock(r: str): bool = moveOn(r, "blocked", "working")
  // the usage limit ends (the environment)
  action LimitLift(r: str): bool = moveOn(r, "limited", "lifted")
  // the agent goes on after its limit ended (the environment: Claude Code's automatic continue, or a person who types
  // to it, as BantoResume in spec/Wake.qnt); bnt does not start it, and its alarm stays until then
  action Resume(r: str): bool = moveOn(r, "lifted", "working")

  // the banto is told that the agent is blocked or limited (alarm::agent_blocked, alarm::agent_limited)
  action Alarm(r: str): bool = all {
    not(NO_BLOCKED_ALARM),
    Stalled.contains(agent.get(r)),
    TELL_NO_MARK or not(alarmed.get(r)),
    // it gives way to the hook that waits for the user's answer
    NOTIFY_BESIDE_ROW or prow.get(r) == "none",
    prow' = prow,
    tell(r),
  }
  // the hook of the prompt tells, once (its mark is told_at of the row)
  action RowTell(r: str): bool = all {
    not(NO_BLOCKED_ALARM),
    agent.get(r) == "blocked",
    prow.get(r) == "open",
    prow' = prow.set(r, "told"),
    tell(r),
  }
  action tell(r: str): bool = all {
    alarmed' = alarmed.set(r, true),
    tells' = tells.set(r, tells.get(r) + 1),
    told' = told, capTold' = capTold, stalls' = stalls, marked' = marked, waitSkipped' = waitSkipped,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, agent' = agent, pend' = pend,
  }
  // the hook of the prompt ends without an answer while the terminal still waits (the environment; no clock counts it)
  action RowEnds(r: str): bool = all {
    agent.get(r) == "blocked",
    prow.get(r) != "none",
    prow' = prow.set(r, "none"),
    alarmed' = alarmed, tells' = tells,
    told' = told, capTold' = capTold, stalls' = stalls, marked' = marked, waitSkipped' = waitSkipped,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, agent' = agent, pend' = pend,
  }

  // ---- the parties a lead's wait watches (the environment) ----
  action partyStep(p: str, from: Set[str], goal: str, isNew: bool): bool = limitStep(p, from, goal, isNew, false)
  // lim: the party stops on its usage limit (its mark is written). A stop or end keeps a mark; running again drops it
  action limitStep(p: str, from: Set[str], goal: str, isNew: bool, lim: bool): bool = all {
    partyEvents < PARTY_EVENTS,
    from.contains(pst.get(p)),
    pst' = pst.set(p, goal),
    pnew' = if (isNew) pnew.set(p, true) else pnew,
    // a stop or end makes an answer asked before it old; running again makes it current, and a moved time no longer
    // matters
    rd' = rd.set(p, if (isNew and rd.get(p) == "asked") "old"
      else if (isNew and rd.get(p) == "line") "lineold"
      else if (not(isNew) and Set("old", "oldnew", "early", "earlyold").contains(rd.get(p))) "asked"
      else if (not(isNew) and rd.get(p) == "lineold") "line"
      else if (not(isNew) and Set("new", "moved").contains(rd.get(p))) "none"
      else rd.get(p)),
    partyEvents' = partyEvents + 1,
    plim' = plim.set(p, isNew and (lim or plim.get(p))),
    missedStop' = missedStop, oldReturn' = oldReturn, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }
  // it stops: idle past the limit, a verdict, a refused step the gate now lets run, a permission prompt that only the
  // terminal can answer (from "ask": the hook of the prompt went)
  action PartyStop(p: str): bool = partyStep(p, Set("run", "ask"), "stop", true)
  // it waits on a permission prompt that the user can answer on the screen: the lead can do nothing about it
  action PartyAsk(p: str): bool = partyStep(p, Set("run"), "ask", false)
  // it stops on its usage limit: hc shows it idle, and it goes on by itself when the limit ends (PartyRun)
  action PartyLimit(p: str): bool = limitStep(p, Set("run"), "stop", true, true)
  action PartyGone(p: str): bool = partyStep(p, Set("run", "call", "ask", "stop", "dead"), "gone", true)
  // its agent dies quietly: the terminal stays live with only the shell, and hc keeps its last status word
  action PartyDie(p: str): bool = partyStep(p, Set("run", "call", "ask"), "dead", true)
  // an event that needs no hand: an idle within a tool call, the end of its own verify, a gate step run again
  action PartyCall(p: str): bool = partyStep(p, Set("run"), "call", false)
  // the call ends, or the lead started it again after the wait returned for its stop
  action PartyRun(p: str): bool = all { not(pnew.get(p)), partyStep(p, Set("call", "ask", "stop", "dead"), "run", false) }
  // the lead runs bnt worker again for the ended worker (it read next) and the gate refuses it: the end is no longer
  // new, and the wait waits for the gate (GateWait in spec/Slots.qnt) instead of returning for the end. It stays
  // gone; at most once per end, so it is not a counted event
  action PartyGated(p: str): bool = all {
    p == "worker",
    pst.get(p) == "gone",
    pnew.get(p),
    pnew' = pnew.set(p, false),
    pst' = pst, rd' = rd, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }

  // ---- reads of a party's state stored later (READS) ----
  // a reader asks hc while the party runs
  action ReadAsk(p: str): bool = all {
    READS != "none",
    rd.get(p) == "none",
    Set("run", "call", "ask").contains(pst.get(p)),
    rd' = rd.set(p, "asked"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }
  // a second reader asks hc after the stop or end while the old answer is still out
  action ReadAskNew(p: str): bool = all {
    rd.get(p) == "old",
    rd' = rd.set(p, "oldnew"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }
  // a read asked before the old answer's ask reads hc only after the stop (the two hc calls overlap): its answer is
  // the stop, with the older ask time
  action ReadAskEarly(p: str): bool = all {
    rd.get(p) == "old",
    rd' = rd.set(p, "early"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }
  // the old (or current) answer is stored. "state": it never overwrites a newer status. "wins": it overwrites it; once
  // the stop was told, the next read stores the stop with a new time. "write": stored before the second read's newer
  // answer, it is written with a later time, the newer answer loses, the stop is told with the old answer's time, and
  // the next read stores the stop with a new time. "ask": stored after the stop of an early read, its later ask wins
  // and overwrites the stop; once the stop was told, the next read stores it with a new time
  action ReadStore(p: str): bool = all {
    Set("asked", "old", "oldnew", "early", "earlyold").contains(rd.get(p)),
    rd' = rd.set(p,
      if (rd.get(p) == "asked") "none"
      else if (READS == "wins" and not(pnew.get(p))) "moved"
      else if (READS == "write" and rd.get(p) == "oldnew") "moved"
      else if (Set("ask", "line").contains(READS) and rd.get(p) == "earlyold" and not(pnew.get(p))) "moved"
      else if (Set("oldnew", "early").contains(rd.get(p))) "new"
      else "none"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }
  // the second read's answer (the stop) is stored first: the old answer then finds a newer status under "state" and
  // "write" (and under "ask" when the second read was asked after it)
  action ReadStoreNew(p: str): bool = all {
    Set("oldnew", "new", "early").contains(rd.get(p)),
    rd' = rd.set(p, if (rd.get(p) == "oldnew") "old" else if (rd.get(p) == "early") "earlyold" else "none"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }

  // hc writes an events line with the state of the running party (the watcher has not read it yet)
  action LineWrite(p: str): bool = all {
    READS != "none",
    rd.get(p) == "none",
    Set("run", "call", "ask").contains(pst.get(p)),
    rd' = rd.set(p, "line"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }
  // the watcher reads the line and stores it. "ask", "write": with hc's time of the state, before the stop, so it
  // never overwrites the stop another reader stored. "line", "wins": once the stop was stored and told, the line read
  // after that overwrites it, and the next read stores the stop with a new time
  action LineStore(p: str): bool = all {
    Set("line", "lineold").contains(rd.get(p)),
    rd' = rd.set(p,
      if (rd.get(p) == "lineold" and Set("line", "wins").contains(READS) and not(pnew.get(p))) "moved"
      else "none"),
    pst' = pst, pnew' = pnew, partyEvents' = partyEvents, missedStop' = missedStop, oldReturn' = oldReturn,
    plim' = plim, limitStopped' = limitStopped,
    keepMsgs, keepWait, keepPush, keepCounts, keepOther, agent' = agent, pend' = pend,
  }

  action readSteps: bool = {
    nondet p = P.oneOf()
    any { ReadAsk(p), ReadAskNew(p), ReadAskEarly(p), ReadStore(p), ReadStoreNew(p), LineWrite(p), LineStore(p) }
  }

  // ---- the hc events stream of a lead's wait (the environment) ----
  action keepAllButStream = all {
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }
  action EvDrop: bool = all {
    ev,
    drops < DROPS,
    ev' = false,
    drops' = drops + 1,
    keepAllButStream,
  }
  action EvBack: bool = all {
    not(ev),
    ev' = true,
    drops' = drops,
    keepAllButStream,
  }

  action partySteps: bool = {
    nondet p = P.oneOf()
    any { PartyStop(p), PartyLimit(p), PartyGone(p), PartyDie(p), PartyCall(p), PartyAsk(p), PartyRun(p), PartyGated(p) }
  }

  // nothing is left to do: every message is posted, delivered by its post, and not unread for a live recipient (the
  // banto was told of one to a recipient that is gone, or of one that reached the push cap), no wait runs and no send
  // is open or pushing. Only here may the run stay where it is; any other state with no action is a deadlock (a stuck
  // message)
  val Finished = M.forall(m => st.get(m) != "none" and not(pend.get(m))
      and (st.get(m) != "unread" or (not(alive(rcpt.get(m))) and told.get(m)) or (capped(m) and capTold.get(m))))
    and R.forall(r => ((wph.get(r) == "none" and not(hostq.get(r))) or not(alive(r))) and gap.get(r) == Set()
      and not(sending.get(r)))
  action Quiet: bool = all {
    Finished,
    keepMsgs, keepWait, keepPush, keepCounts, keepParty, keepOther, agent' = agent, pend' = pend,
  }

  // The steps the system owes, in one predicate: the post's own delivery, a redelivery, an open send, the wait's steps,
  // the agent's inbox and turn end, the host's pass, a lost wait found, the banto told of a message to a recipient that
  // is gone, of a message that reached the push cap or of an agent that is blocked or limited, the start after a limit (the steps of the environment, such as a
  // post, a withdrawal, a turn the agent starts by itself, a death, a person's answer or a party's event, may happen
  // but are not owed). Stuck: none of them can happen, and the run is not finished (the explicit search runs with
  // deadlock checking off, so the bounded properties name it)
  val CanStep = Finished or M.exists(m => tellable(m) or capTellable(m)) or R.exists(r => {
    val u = unreadTo(r)
    val ph = wph.get(r)
    val ag = agent.get(r)
    M.exists(m => rcpt.get(m) == r and pend.get(m))
    or (u.exists(m => not(sent.get(m)) and belowCap(m)) and canPush(r) and gap.get(r) == Set())
    or gap.get(r) != Set()
    or sending.get(r)
    or ph != "none"
    or ag == "working"
    or (hostq.get(r) and ag == "idle")
    or (not(WAIT_DEATH_UNSEEN) and lostWait(r) != Set())
    or (not(NO_BLOCKED_ALARM) and Stalled.contains(ag) and not(alarmed.get(r)))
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
    sendInWait' = false, pushedWithdrawn' = false, pushedRead' = false, sdkInWait' = false, pushedLimited' = false,
    marked' = R.mapBy(r => false),
    gap' = R.mapBy(r => Set()),
    sending' = R.mapBy(r => false), waitedOnSend' = false,
    told' = M.mapBy(m => false),
    capTold' = M.mapBy(m => false),
    alarmed' = R.mapBy(r => false),
    tells' = R.mapBy(r => 0),
    prow' = R.mapBy(r => "none"),
    stalls' = 0,
    pst' = P.mapBy(p => "run"),
    pnew' = P.mapBy(p => false),
    rd' = P.mapBy(p => "none"),
    partyEvents' = 0,
    plim' = P.mapBy(p => false), limitStopped' = false,
    missedStop' = false, oldReturn' = false, waitSkipped' = false,
    age' = 0,
    wage' = R.mapBy(r => 0),
    sage' = 0,
    tellAge' = 0,
    stuckAge' = R.mapBy(r => 0),
    ev' = true,
    drops' = 0,
    wspan' = R.mapBy(r => "none"),
    nudged' = R.mapBy(r => false),
    silentIdle' = false,
  }

  action init = {
    nondet t = setOfMaps(M, R).oneOf()
    nondet s = setOfMaps(R, Set("term", "sdk")).oneOf()
    nondet k = setOfMaps(M, if (LAND) Set(false, true) else Set(false)).oneOf()
    initLand(t, k, s)
  }

  // the clocks, counted in the steps of one recipient (steps of the other recipient run beside them and add no wait):
  // a message ages while it is unread and its recipient lives (and the banto was not told that it reached the push
  // cap: then it is the banto's to handle); a wait ages while it waits with a message unread, and
  // starts again from 0 when it is not waiting. They stop at K + 1, so that the state stays finite
  action tick(r: str): bool = all {
    age' = if (K_MAIL >= 0 and rcpt.get(1) == r and st.get(1) == "unread" and alive(r)
      and not(capped(1) and capTold.get(1))) min(age + 1, K_MAIL + 1) else age,
    wage' = R.mapBy(q =>
      if (q != r or K_WAIT < 0) wage.get(q)
      else if (Waiting.contains(wph.get(q)) and wanted(q) != Set()) min(wage.get(q) + 1, K_WAIT + 1)
      else if (Waiting.contains(wph.get(q))) wage.get(q)
      else 0),
    sage' = if (K_STOP < 0 or not(watches(r))) sage
      else if (Set("loop", "seen").contains(wph.get(r)) and P.exists(p => pnew.get(p))) min(sage + 1, K_STOP + 1)
      else 0,
    // the tell clocks look at the state before the step, as the others do, and start again from 0 when it is over
    tellAge' = if (K_TELL < 0 or rcpt.get(1) != r) tellAge else if (deadUntold(1)) min(tellAge + 1, K_TELL + 1) else 0,
    stuckAge' = R.mapBy(q =>
      if (q != r or K_TELL < 0) stuckAge.get(q) else if (stuckUntold(q)) min(stuckAge.get(q) + 1, K_TELL + 1) else 0),
  }

  pure def min(a: int, b: int): int = if (a < b) a else b
  pure def max(a: int, b: int): int = if (a > b) a else b

  // the steps of recipient r: those on its messages, and its own
  action msgSteps(r: str): bool = {
    nondet m = M.filter(m => rcpt.get(m) == r).oneOf()
    any { Post(m), DeliverPost(m), Withdraw(m), TellDead(m), TellCapped(m) }
  }

  action system(r: str): bool = any {
    msgSteps(r), Redeliver(r), DeliverSend(r), DeadWaitFound(r),
    WaitStart(r), WaitTake(r), WaitSee(r), WaitTimeout(r), WaitUnblock(r), WaitReread(r), WaitStop(r), WaitPrint(r),
    WaitMark(r), WaitDie(r),
    LandStart(r), LandAct(r), LandPr(r), LandDone(r), LandPoll(r), LandTake(r), LandEnd(r),
    Inbox(r), AgentStop(r), AgentStopAgain(r), AgentTurn(r), HostPass(r), AgentDie(r),
    AgentBlock(r), AgentAsk(r), AgentLimit(r), Unblock(r), LimitLift(r), Resume(r), Alarm(r), RowTell(r),
    partySteps,
    Quiet,
  }

  // one step of recipient r that takes action a (the tests use it to pick the action)
  action by(r: str, a: bool): bool = all { a, tick(r), rcpt' = rcpt, rep' = rep, surf' = surf, ev' = ev, drops' = drops }

  // DeliverEnd does not count on the clocks (the tell clocks too): it ends the delivery step before it (one step before
  // the delivery lock was kept across a push), so the bounds keep their meaning
  action step = {
    nondet r = R.oneOf()
    any {
      all { system(r), tick(r), rcpt' = rcpt, rep' = rep, surf' = surf, ev' = ev, drops' = drops },
      all { DeliverEnd(r), age' = age, wage' = wage, sage' = sage, tellAge' = tellAge, stuckAge' = stuckAge, rcpt' = rcpt,
        rep' = rep,
        surf' = surf, ev' = ev, drops' = drops },
      // the reads of a party's state are inside a wait's poll (or another reader's step): no clock counts them
      all {
        readSteps,
        age' = age, wage' = wage, sage' = sage, tellAge' = tellAge, stuckAge' = stuckAge, rcpt' = rcpt, rep' = rep,
        surf' = surf, ev' = ev, drops' = drops,
      },
      // the stream of a lead's wait drops or comes back (the environment; no clock counts it)
      all {
        any { EvDrop, EvBack },
        age' = age, wage' = wage, sage' = sage, tellAge' = tellAge, stuckAge' = stuckAge, rcpt' = rcpt, rep' = rep,
        surf' = surf,
      },
      all {
        RowEnds(r),
        age' = age, wage' = wage, sage' = sage, tellAge' = tellAge, stuckAge' = stuckAge, rcpt' = rcpt, rep' = rep,
        surf' = surf, ev' = ev, drops' = drops,
      },
    }
  }

  // ---- properties (stage 20a, 5.2: 1 to 6; 6a is the double delivery of stage 20b5; 7 to 13 the gaps found later) ----
  // 1. a message read (or done) was shown to its recipient (a report a land acted on, too)
  val ReadIsDelivered = M.forall(m => st.get(m) == "read" implies inCtx.get(m))
  // 2. no hc send while the recipient's wait is waiting for messages
  val NoSendWhileWaiting = not(sendInWait)
  // 7. no push at all while the recipient's wait is waiting for messages: no hc send, and no input to an SDK host
  val NoPushWhileWaiting = not(sendInWait) and not(sdkInWait)
  // 3. a message recorded as sent and still unread has someone who will make its recipient read it (the agent is in a
  // turn, a wait has it, or the host keeps it)
  val SentMeansSomeoneWillRead = M.forall(m =>
    (st.get(m) == "unread" and sent.get(m) and alive(rcpt.get(m))) implies
      (inTurn(rcpt.get(m)) or wph.get(rcpt.get(m)) != "none" or hostq.get(rcpt.get(m))))
  // 4. a withdrawn message is not pushed to anyone
  val WithdrawnIsInert = not(pushedWithdrawn)
  // 5. an unread message to a live recipient is read within K_MAIL steps of the recipient (and the run does not stop
  // before)
  val UnreadReadWithinK = K_MAIL < 0 or (age <= K_MAIL and not(st.get(1) == "unread" and alive(rcpt.get(1)) and Stuck))
  // 6. a waiting wait returns within K_WAIT steps once a message is unread (and the run does not stop before), and a
  // wait never returns while it leaves out a message that is unread; a land too, once a message it does not pass is
  // unread, in its long steps as well
  val WaitReturnsOnMail = not(waitSkipped) and (K_WAIT < 0 or (R.forall(r => wage.get(r) <= K_WAIT
    and not(Waiting.contains(wph.get(r)) and wanted(r) != Set() and Stuck))))
  // 6a. delivery pushes a message to its recipient at most once, and once more after each hand back
  val DeliveredOnce = M.forall(m => pushes.get(m) <= 1 + backs.get(m))
  // 8. the banto is told of an unread message whose recipient is gone, also when it was sent: within K_TELL steps of
  // its recipient (the clock follows message 1), and the run does not stop before
  val DeadRecipientIsTold = (K_TELL < 0 or tellAge <= K_TELL) and not(Stuck and M.exists(m => deadUntold(m)))
  // 9. the banto is told of an agent that is blocked or limited, also after its limit ended until it works again (the
  // run does not stop before); the start after a limit is the environment's (Resume)
  val StuckAgentIsTold = not(Stuck and R.exists(r => Stalled.contains(agent.get(r)) and not(alarmed.get(r))))
  // 12. an agent blocked or limited with a message unread is told to the banto (the alarm) within K_TELL steps of the
  // agent, and the run does not stop before
  val StuckAgentToldWithinK = K_TELL < 0 or R.forall(r => stuckAge.get(r) <= K_TELL and not(stuckUntold(r) and Stuck))
  // 13. redelivery pushes a message at most PUSH_CAP times (deliver::REDELIVER_MAX); the post's own delivery may add
  // one when it comes late
  val PushesWithinCap = M.forall(m => pushes.get(m) <= PUSH_CAP + 1)
  // 14. a message that reached the push cap unread is told to the banto (the run does not stop before)
  val CappedIsTold = not(Stuck and M.exists(m => capped(m) and not(capTold.get(m))))
  // 10. a lead's wait does not end at its limit while a party's stop or end is new, and it returns for it within K_STOP
  // steps of the lead (a stopped reviewer too, not only a worker)
  val WaitReturnsOnStop = not(missedStop) and (K_STOP < 0 or sage <= K_STOP)
  // 11. a lead's wait returns for a party only for a new stop or end: not for one it returned for before, and not for
  // an event that needs no hand
  val NoReturnForOldStop = not(oldReturn)
  // 12. a wait does not wait for a delivery that pushes (an hc send can take up to about 75 seconds)
  val NoWaitOnSend = not(waitedOnSend)
  // 13. the banto is told of one stall of an agent (a permission prompt) once: the notice's mark keeps a second one out,
  // and the notice of the Notification hook gives way to the hook of a prompt that can be answered on the screen
  val OneTellPerStall = R.forall(r => tells.get(r) <= 1)
  // 15. nothing is pushed (no hc send, no SDK input) to an agent stopped on its usage limit, until its next normal turn
  // (bnt does not start it after its limit: docs/decisions/20261204-remaining-today-lines.md, Limit resume)
  val NoSendWhileLimited = not(pushedLimited)
  // 16. a message held while its recipient was limited is pushed once the mark is gone: the run does not stop with an
  // idle recipient that has an unread message not sent and below the push cap
  val HeldIsSentAfterLimit = not(Stuck and R.exists(r => agent.get(r) == "idle"
    and unreadTo(r).exists(m => not(sent.get(m)) and belowCap(m))))

  // 17. a lead's wait never tells a party stopped on its usage limit as stopped without a report (which tells the lead
  // to start it again): the mark wins over hc's idle, as in bnt next
  val LimitedIsNotToldStopped = not(limitStopped)

  // 18. a message read before a delivery's push (bnt inbox, a wait) is not pushed: a redelivery that looked while it
  // was unread reads it again right before the hc send (docs/decisions/20261208-redeliver-read-race.md)
  val ReadIsNotPushed = not(pushedRead)

  // 19. a lead's turn does not end after its wait or land was killed while its next step is the background wait or
  // land, unless its Stop told it so once in that span (docs/decisions/20261208-stop-hook-dead-wait.md)
  val IdleWithoutWaitIsNoticed = not(silentIdle)

  val Safety = ReadIsDelivered and NoSendWhileWaiting and NoPushWhileWaiting and SentMeansSomeoneWillRead
    and WithdrawnIsInert and DeliveredOnce and WaitReturnsOnStop and NoReturnForOldStop and NoWaitOnSend
    and PushesWithinCap and OneTellPerStall and NoSendWhileLimited and LimitedIsNotToldStopped and ReadIsNotPushed
    and IdleWithoutWaitIsNoticed
  val Bounded = UnreadReadWithinK and WaitReturnsOnMail and DeadRecipientIsTold and StuckAgentIsTold
    and WaitReturnsOnStop and StuckAgentToldWithinK and CappedIsTold and HeldIsSentAfterLimit and LimitedIsNotToldStopped
    and IdleWithoutWaitIsNoticed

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
    pushedRead.in(Set(false, true)),
    sdkInWait.in(Set(false, true)),
    pushedLimited.in(Set(false, true)),
    marked.in(setOfMaps(R, Set(false, true))),
    gap.in(setOfMaps(R, M.powerset())),
    sending.in(setOfMaps(R, Set(false, true))),
    waitedOnSend.in(Set(false, true)),
    told.in(setOfMaps(M, Set(false, true))),
    capTold.in(setOfMaps(M, Set(false, true))),
    alarmed.in(setOfMaps(R, Set(false, true))),
    tells.in(setOfMaps(R, 0.to(2))),
    prow.in(setOfMaps(R, Set("none", "open", "told"))),
    stalls.in(0.to(STALLS)),
    pst.in(setOfMaps(P, PartyStates)),
    pnew.in(setOfMaps(P, Set(false, true))),
    rd.in(setOfMaps(P, ReadStates)),
    partyEvents.in(0.to(PARTY_EVENTS)),
    plim.in(setOfMaps(P, Set(false, true))),
    limitStopped.in(Set(false, true)),
    missedStop.in(Set(false, true)),
    oldReturn.in(Set(false, true)),
    waitSkipped.in(Set(false, true)),
    age.in(0.to(max(K_MAIL + 1, 0))),
    wage.in(setOfMaps(R, 0.to(max(K_WAIT + 1, 0)))),
    sage.in(0.to(max(K_STOP + 1, 0))),
    tellAge.in(0.to(max(K_TELL + 1, 0))),
    stuckAge.in(setOfMaps(R, 0.to(max(K_TELL + 1, 0)))),
    ev.in(Set(false, true)),
    drops.in(0.to(DROPS)),
    wspan.in(setOfMaps(R, Set("none", "open", "ended"))),
    nudged.in(setOfMaps(R, Set(false, true))),
    silentIdle.in(Set(false, true)),
  }

  val Lemmas = all {
    // reads are only with READS, and a moved stop time only in the broken variants
    READS == "none" implies P.forall(p => rd.get(p) == "none"),
    Set("none", "state").contains(READS) implies P.forall(p => rd.get(p) != "moved"),
    // a party has the usage-limit mark only while it is stopped or ended, and a wait tells it as stopped only in the
    // broken variant
    P.forall(p => plim.get(p) implies Set("stop", "gone").contains(pst.get(p))),
    not(WAIT_IGNORES_LIMIT) implies not(limitStopped),
    // a turn of the lead ends untold with no wait only in the broken variant
    not(IDLE_UNSEEN) implies not(silentIdle),
    // an agent stopped on its usage limit has the mark (it goes only on the next normal turn)
    R.forall(r => Limited.contains(agent.get(r)) implies marked.get(r)),
    // the banto is told of a stall only while its alarm is on
    R.forall(r => not(alarmed.get(r)) implies tells.get(r) == 0),
    // and not before the hook of its prompt told, while that waits
    not(NOTIFY_BESIDE_ROW) implies R.forall(r => prow.get(r) == "open" implies not(alarmed.get(r))),
    // the alarm of a stall ends with it
    R.forall(r => alarmed.get(r) implies (Stalled.contains(agent.get(r)) or agent.get(r) == "gone")),
    // an agent stalls only without a wait
    R.forall(r => Stalled.contains(agent.get(r)) implies wph.get(r) == "none"),
    // the reread after the lock went is only in the broken variant
    not(UNLOCK_BEFORE_REREAD) implies R.forall(r => wph.get(r) != "reread"),
    // the wait lock is held exactly while the wait (or the land) waits, or a wait at its limit is blocked
    R.forall(r => wlock.get(r) iff (Waiting.contains(wph.get(r)) or wph.get(r) == "blocked")),
    not(WAIT_ON_SEND) implies R.forall(r => wph.get(r) != "blocked"),
    // only a lead runs a land, and only a land runs a long step
    R.forall(r => wph.get(r) == "land" implies (LAND and r == "lead")),
    R.forall(r => lsync.get(r) implies wph.get(r) == "land"),
    // the reports a land acted on are its recipient's, posted, and unread or read only with LAND_MARKS_EARLY
    R.forall(r => wph.get(r) == "land" implies wset.get(r).forall(m => rcpt.get(m) == r and rep.get(m) and st.get(m) != "none")),
    not(SLOW_WAIT) implies R.forall(r => wph.get(r) != "seen"),
    // a split send is only in SEND_GAP and REREAD_EARLY
    not(SEND_GAP or REREAD_EARLY) implies R.forall(r => gap.get(r) == Set()),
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
    // before the post's own delivery, only redelivery pushed (it stops at the cap)
    not(NO_CAP) implies M.forall(m => pend.get(m) implies pushes.get(m) <= PUSH_CAP),
    // a message not posted yet is untouched
    M.forall(m => st.get(m) == "none" implies (not(sent.get(m)) and pushes.get(m) == 0 and backs.get(m) == 0 and not(inCtx.get(m)) and not(pend.get(m)))),
    // an idle agent with an unread message that was sent has its host's queue or a wait that has it
    M.forall(m => (st.get(m) == "unread" and sent.get(m) and agent.get(rcpt.get(m)) == "idle") implies
      (hostq.get(rcpt.get(m)) or Set("loop", "seen", "blocked", "land", "got").contains(wph.get(rcpt.get(m))))),
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// The bounds start from stage 20a, 5.3: two recipients, three messages, one death, two turns an agent starts by
// itself, two waits. The clocks count the steps of one recipient, so the bounded properties are checked with one
// recipient at a time, one clock at a time (MailLeadRead*, MailLeadWait, MailWorkerRead*, MailWorkerWait); K = -1
// turns a clock off. K_WAIT is the smallest bound that passes (10 breaks): an SDK host's wait now holds delivery off
// too, so the longest wait is shorter than before (it was 14), and MailSlowWait keeps its one step over the bound.
// The parties (P), the stalls (STALLS) and the other new parts are checked in small instances of their own; the
// tell clocks (K_TELL) only in MailStalls and the two variants that break them.

// the safety properties with both recipients (the inductive invariant Ind)
module MailBase {
  import Mail(R = Set("lead", "worker"), M = 1.to(3), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 1, K_TELL = -1, PUSH_CAP = 2,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "state", DROPS = 1, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = true, LAND_PR_BLOCKS = false).*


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

  // a wait does not begin while a delivery that began before it still pushes (it returns at once); after that push it
  // begins, and the message pushed once is not pushed again
  run waitStartsAfterSendTest =
    initWith(toLead, terms)
      .then(by("lead", Post(1)))
      .then(by("lead", DeliverPost(1)))
      .expect(sending.get("lead") and pushes.get(1) == 1)
      .then(by("lead", Inbox("lead")))
      .then(by("lead", DeliverEnd("lead")))
      .then(by("lead", WaitStart("lead")))
      .expect(wph.get("lead") == "loop" and not(sending.get("lead")) and pushes.get(1) == 1 and Safety)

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

  // after the approval, a request during the sync of a behind PR returns the land, which prints it before it marks it
  run landReturnsInItsPrStepTest =
    initLand(toLead, Map(1 -> false, 2 -> false, 3 -> false), terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", LandStart("lead")))
      .then(by("lead", LandPr("lead")))
      .then(by("lead", Post(1)))
      .then(by("lead", DeliverPost(1)))
      .expect(lsync.get("lead") and pushes.get(1) == 0)
      .then(by("lead", LandTake("lead")))
      .then(by("lead", WaitPrint("lead")))
      .then(by("lead", WaitMark("lead")))
      .expect(st.get(1) == "read" and inCtx.get(1) and Safety)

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

  // a message handed back after it was pushed PUSH_CAP times is not redelivered, and the banto is told of it once
  run pushCapStopsRedeliveryTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .then(by("worker", DeliverEnd("worker")))
      .then(by("worker", AgentStopAgain("worker")))
      .then(by("worker", Redeliver("worker")))
      .then(by("worker", DeliverEnd("worker")))
      .then(by("worker", AgentStopAgain("worker")))
      .expect(capped(3) and pushes.get(3) == 2 and agent.get("worker") == "idle" and Safety)
      .then(by("worker", Redeliver("worker")))
      .fail()

  run pushCapIsToldOnceTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .then(by("worker", DeliverEnd("worker")))
      .then(by("worker", AgentStopAgain("worker")))
      .then(by("worker", Redeliver("worker")))
      .then(by("worker", DeliverEnd("worker")))
      .then(by("worker", AgentStopAgain("worker")))
      .then(by("worker", TellCapped(3)))
      .expect(capTold.get(3) and st.get(3) == "unread" and Safety)
      .then(by("worker", TellCapped(3)))
      .fail()

  // an SDK host's wait holds delivery off as a terminal's does: the wait takes the message
  run sdkWaitTakesWhatDeliveryLeftTest =
    initWith(toLead, Map("lead" -> "sdk", "worker" -> "term"))
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", AgentStop("lead")))
      .then(by("lead", Post(1)))
      .then(by("lead", DeliverPost(1)))
      .expect(pushes.get(1) == 0 and not(hostq.get("lead")) and agent.get("lead") == "idle")
      .then(by("lead", WaitTake("lead")))
      .expect(sent.get(1) and wph.get("lead") == "got" and Safety)

  // a lead whose wait was killed while its next step needs one is blocked once at its Stop, and the Stop right after
  // passes; a lead that never ran a wait is not told
  run idleLeadIsToldOnceTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", AgentStop("lead")))
      .expect(agent.get("lead") == "idle" and not(nudged.get("lead")))
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", WaitDie("lead")))
      .then(by("lead", AgentStop("lead")))
      .expect(agent.get("lead") == "working" and nudged.get("lead") and Safety)
      .then(by("lead", AgentStop("lead")))
      .expect(agent.get("lead") == "idle" and not(silentIdle) and Safety)

  // after the block the lead starts a wait (a new span); a wait that returned is not told of
  run returnedWaitIsNotToldTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", WaitDie("lead")))
      .then(by("lead", AgentStop("lead")))
      .expect(nudged.get("lead"))
      .then(by("lead", WaitStart("lead")))
      .expect(not(nudged.get("lead")) and wspan.get("lead") == "open")
      .then(by("lead", WaitTimeout("lead")))
      .then(by("lead", AgentStop("lead")))
      .expect(agent.get("lead") == "idle" and wspan.get("lead") == "ended" and Safety)

  // a lead's wait returns once for a stopped reviewer, and the next wait does not return for the same stop
  run waitReturnsOnceForStopTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", PartyStop("reviewer")))
      .then(by("lead", WaitStop("lead")))
      .expect(wph.get("lead") == "none" and not(pnew.get("reviewer")) and Safety)
      .then(by("lead", WaitStart("lead")))
      .expect(not(P.exists(p => sees(p))))

  // a lead's wait returns once for an ended worker; the next wait does not return for the same end, nor for an end
  // whose relaunch the gate refused
  run waitReturnsOnceForGoneTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", PartyGone("worker")))
      .then(by("lead", WaitStop("lead")))
      .expect(not(pnew.get("worker")) and Safety)
      .then(by("lead", WaitStart("lead")))
      .expect(not(P.exists(p => sees(p))))

  run gatedGoneIsNotSeenTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", PartyGone("worker")))
      .then(by("lead", PartyGated("worker")))
      .then(by("lead", WaitStart("lead")))
      .expect(not(P.exists(p => sees(p))) and Safety)

  // a blocked agent is told to the banto, and a person's answer starts it again
  run blockedAgentIsToldTest =
    initWith(toLead, terms)
      .then(by("worker", AgentTurn("worker")))
      .then(by("worker", AgentBlock("worker")))
      .expect(not(alarmed.get("worker")))
      .then(by("worker", Alarm("worker")))
      .then(by("worker", Unblock("worker")))
      .expect(agent.get("worker") == "working" and not(alarmed.get("worker")) and Safety)

  // the hook of a prompt that the user can answer on the screen tells the banto, once, also after it ended
  run rowTellsOnceTest =
    initWith(toLead, terms)
      .then(by("worker", AgentTurn("worker")))
      .then(by("worker", AgentAsk("worker")))
      .then(by("worker", RowTell("worker")))
      .then(by("worker", RowEnds("worker")))
      .expect(prow.get("worker") == "none" and alarmed.get("worker") and tells.get("worker") == 1)

  // a wait does not return for a blocked worker whose prompt the user can answer on the screen; it does when the hook of
  // the prompt went and the worker is still blocked
  run waitStaysForPromptOnScreenTest =
    initWith(toLead, terms)
      .then(by("lead", AgentTurn("lead")))
      .then(by("lead", WaitStart("lead")))
      .then(by("lead", PartyAsk("worker")))
      .expect(not(P.exists(p => sees(p))))
      .then(by("lead", PartyStop("worker")))
      .then(by("lead", WaitStop("lead")))
      .expect(wph.get("lead") == "none" and Safety)

  // a message that was sent and is unread when its recipient dies is told to the banto
  run deadSentIsToldTest =
    initWith(toLead, terms)
      .then(by("worker", Post(3)))
      .then(by("worker", DeliverPost(3)))
      .then(by("worker", AgentDie("worker")))
      .expect(sent.get(3) and tellable(3))
      .then(by("worker", TellDead(3)))
      .expect(told.get(3) and DeadRecipientIsTold)
}

// every state with one recipient and one clock: the bounded properties
// The surface of the recipient (term or sdk) is chosen at init and never changes, so the states of one recipient are
// those of its terminal and those of its SDK host: each is its own search (one took too long,
// docs/decisions/20261204-spec-split-heavy-instances.md)
module MailLeadReadTerm {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 29, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = L::initWith(Map(1 -> "lead", 2 -> "lead"), Map("lead" -> "term"))
  action step = L::step
  val Bounded = L::Bounded
}

module MailLeadReadSdk {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 29, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = L::initWith(Map(1 -> "lead", 2 -> "lead"), Map("lead" -> "sdk"))
  action step = L::step
  val Bounded = L::Bounded
}

module MailLeadWait {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailWorkerReadTerm {
  import Mail(R = Set("worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 28, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = L::initWith(Map(1 -> "worker", 2 -> "worker"), Map("worker" -> "term"))
  action step = L::step
  val Bounded = L::Bounded
}

module MailWorkerReadSdk {
  import Mail(R = Set("worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 28, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = L::initWith(Map(1 -> "worker", 2 -> "worker"), Map("worker" -> "sdk"))
  action step = L::step
  val Bounded = L::Bounded
}

module MailWorkerWait {
  import Mail(R = Set("worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

// a lead that runs bnt land: its wait returns on a message that is not a report, in the long steps too. One search
// took too long, so it is four parts: the surface of the lead (term or sdk) and whether message 1 is a report (rep)
// are chosen at init and never change, so the parts together reach every state of one search from every initial
// state (docs/decisions/20261204-split-mail-land-wait.md)
module MailLandWaitTermRep {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = {
    nondet k2 = Set(false, true).oneOf()
    L::initLand(Map(1 -> "lead", 2 -> "lead"), Map(1 -> true, 2 -> k2), Map("lead" -> "term"))
  }
  action step = L::step
  val Bounded = L::Bounded
}

module MailLandWaitTermNoRep {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = {
    nondet k2 = Set(false, true).oneOf()
    L::initLand(Map(1 -> "lead", 2 -> "lead"), Map(1 -> false, 2 -> k2), Map("lead" -> "term"))
  }
  action step = L::step
  val Bounded = L::Bounded
}

module MailLandWaitSdkRep {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = {
    nondet k2 = Set(false, true).oneOf()
    L::initLand(Map(1 -> "lead", 2 -> "lead"), Map(1 -> true, 2 -> k2), Map("lead" -> "sdk"))
  }
  action step = L::step
  val Bounded = L::Bounded
}

module MailLandWaitSdkNoRep {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false) as L
  action init = {
    nondet k2 = Set(false, true).oneOf()
    L::initLand(Map(1 -> "lead", 2 -> "lead"), Map(1 -> false, 2 -> k2), Map("lead" -> "sdk"))
  }
  action step = L::step
  val Bounded = L::Bounded
}

// a lead whose bnt land also runs the steps after the merge approval (the PR wait, sync of a behind PR): its wait
// returns on a message that is not a report, in those steps too, and prints before it marks (one land call, no deaths:
// the bounds of MailLandBlocksOnSync, so that the search stays within minutes)
module MailLandAfter {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 0, MISS = 1, WAITS = 1, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = true, LAND_PR_BLOCKS = false).*

}

// every state of a lead's wait with a worker and a reviewer that may stop or end: WaitReturnsOnStop with its bound.
// K_STOP is the smallest bound that passes (10 breaks: main's PartyGated adds one step of the lead)
module MailLeadStop {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = 11,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 1, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}
// a lead's wait trusts hc's status word only (the code before docs/decisions/20261208-detect-dead-agent.md): a party
// whose agent died quietly keeps its last word, the wait never returns for it, and it ends at its limit with the death
// new or waits past the bound
module MailQuietDeathUnseen {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = 11,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 1, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = true,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}
// the lead's Stop does not look at whether the wait its next step needs runs (the code before
// docs/decisions/20261208-stop-hook-dead-wait.md): its turn ends idle with no wait, and nobody notices
module MailIdleUnseen {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = true,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 1, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}
// a lead's wait does not read a party's usage-limit mark (the code before
// docs/decisions/20261204-wait-reads-limited-mark.md): it tells a limited party as stopped
module MailWaitIgnoresLimit {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = true,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}
// a lead's wait trusts its hc events stream alone and does not ask hc while the stream is down: it misses a stop
// whose line it had not read when the stream dropped, and ends at its limit with the stop new
module MailPushNoFallback {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 1, PUSH_NO_FALLBACK = true, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// broken variants: each must break its property
module MailReadBeforePrint {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = true,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailUnlockBeforeReread {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = true,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailBgWaitDies {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = true,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailDeliverNoReread {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = true,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailKeptDeferred {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = true,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailNoHandBack {
  import Mail(R = Set("lead", "worker"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = true,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailLateSend {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 29, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = true,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

module MailSlowWait {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = true,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

// a wait skips a message that was sent and is unread
module MailWaitSkipsSent {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = true,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a lead's wait returns for an event that needs no hand
module MailIdleInCall {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = true,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a lead's wait returns for a blocked party whose prompt the user can answer on the screen
module MailAskReturns {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = true,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a wait that starts while a delivery pushes waits for it
module MailWaitOnSend {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = true,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a land waits inside sync without looking at messages (smaller bounds than the others: the search reaches the
// break sooner, and one land call is enough to show it)
module MailLandBlocksOnSync {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 0, MISS = 1, WAITS = 1, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = true, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

// after the approval, a land waits for the PR and runs its steps without looking at messages
module MailLandPrBlocks {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 0, MISS = 1, WAITS = 1, K_MAIL = -1, K_WAIT = 11, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = true, LAND_PR_BLOCKS = true).*

}

// a land marks a report read before it prints it
module MailLandMarksEarly {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = true, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = true, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

// a lead's wait returns for a stopped worker only (a reviewer that stops without reporting is left until the limit)
module MailWaitWorkerOnly {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = 11,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = true,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// deliver_inner only looks at the wait lock and sends in a step of its own (the code before 20261203)
module MailSendGap {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = true,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// deliver_inner reads the messages again only before its hc calls, and sends in a step of its own (the code before
// 20261208): a read that comes before the send is pushed
module MailRereadEarly {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = true,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

}

// delivery to an SDK host does not look at the wait lock (the code before 20261203)
module MailSdkIgnoresWait {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = true,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a lead's wait returns for an ended worker each time, also when it already returned for it or the gate holds its
// relaunch (the code before wait::stop_unseen)
module MailStaleGone {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = true,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a reader's answer asked before a party stopped or ended overwrites the newer status, so a told stop gets a new time
// and looks new again (the code before docs/decisions/20261204-two-lead-waits-tell-gone-once.md)
module MailOldReadWins {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "wins", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// status_at is the write time and a store compares it with its ask (the first fix): an old answer stored before a newer
// one makes the newer one lose, and the told stop gets a new time (the reverse order of the vet's finding)
module MailWriteTimeCompare {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "write", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a reader's answer is stored with its ask time and only over an older ask: a read asked before another one but
// answered after the stop (the two hc calls overlap) loses to the other's old answer, so a told stop gets a new time
// and looks new again (the code before docs/decisions/20261209-fix-flaky-lead-wait-test.md)
module MailAskTimeCompare {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "ask", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// the watcher gives an events line the time it read it (the code before
// docs/decisions/20261204-watcher-old-line-keeps-newer-status.md): a line about the running party that waited in the
// pipe until after the stop was stored and told overwrites it, and the told stop gets a new time
module MailOldLineWins {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set("worker", "reviewer"), PARTY_EVENTS = 2, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "line", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// the design with a background wait that may be killed: the lost wait is found, and the messages are still read
module MailBgWaitFound {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 20, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = true,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// every state with a blocked or limited agent and a recipient that may die: the bounded properties (a message held
// while limited goes out after the limit, HeldIsSentAfterLimit, among them), with the tell clocks (K_TELL = 3 is the
// smallest bound that passes: 2 breaks StuckAgentToldWithinK)
module MailStalls {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 1, K_TELL = 3, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// delivery sends to an agent stopped on its usage limit (the code before
// docs/decisions/20261204-hold-delivery-while-limited.md)
module MailSendWhileLimited {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 1, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = true,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// the usage-limit mark stays after the next normal turn, so delivery holds the messages for good
module MailMarkStays {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 1, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = true,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// the banto is told only of unread messages that were not sent, with the tell clock on
module MailDeadSentSilent {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = 3, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = true,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// nothing tells the banto of a blocked or limited agent, with the tell clock on
module MailNoBlockedAlarm {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 1, K_TELL = 3, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = true,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// every state with a push cap the bounds reach (PUSH_CAP = 1: a message handed back once is
// capped): the bounded properties, CappedIsTold among them. The other instances set PUSH_CAP = 5, past the pushes their
// bounds reach (at most MISS + 2), so the cap does not change what they check; MailBase sets 2
module MailPushCap {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// redelivery pushes past the cap (the code before docs/decisions/20261203-redeliver-cap.md)
module MailNoCap {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = true,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// nothing tells the banto of a message that reached the push cap
module MailNoCapTell {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = true,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// the permission prompt notice does not look at its mark (the hook tells the banto each time it runs)
module MailTellNoMark {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 1, K_TELL = -1, PUSH_CAP = 1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = true,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// the permission prompt notice does not look whether the hook of the prompt waits: both tell the banto
module MailNotifyBesideRow {
  import Mail(R = Set("lead"), M = 1.to(1), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = -1, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 1, K_TELL = -1, PUSH_CAP = 1,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = true,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// a background wait may be killed, and nothing finds it
module MailBgWaitLost {
  import Mail(R = Set("lead"), M = 1.to(2), DEATHS = 1, MISS = 2, WAITS = 2, K_MAIL = 29, K_WAIT = -1, K_STOP = -1,
    P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 5,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = true,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = true,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*
}

// The setup that tests/spec_mail.rs replays against the code (quint run --mbt through quint-connect;
// docs/decisions/20261210-mail-trace-replay.md): one lead and one worker on terminals, three messages (two to the
// worker, one to the lead), no deaths, stalls, parties, land, reads or stream drops. Each step is one named action
// (quint-connect reads mbt::actionTaken), a step of Mail through `by`. Not an instance in spec/expect.txt
module MailTrace {
  import Mail(R = Set("lead", "worker"), M = 1.to(3), DEATHS = 0, MISS = 2, WAITS = 3, K_MAIL = -1, K_WAIT = -1,
    K_STOP = -1, P = Set(), PARTY_EVENTS = 0, STALLS = 0, K_TELL = -1, PUSH_CAP = 2,
    READ_BEFORE_PRINT = false,
    UNLOCK_BEFORE_REREAD = false,
    BG_WAIT_DIES = false,
    DELIVER_NO_REREAD = false,
    KEPT_DEFERRED = false,
    NO_HAND_BACK = false,
    SLOW_WAIT = false,
    LATE_SEND = false,
    WAIT_SKIPS_SENT = false,
    IDLE_IN_CALL = false,
    ASK_RETURNS = false,
    WAIT_ON_SEND = false,
    SEND_GAP = false,
    REREAD_EARLY = false,
    SDK_IGNORES_WAIT = false,
    DEAD_SENT_SILENT = false,
    WAIT_DEATH_UNSEEN = false,
    NO_BLOCKED_ALARM = false,
    IDLE_UNSEEN = false,
    WAIT_WORKER_ONLY = false,
    NO_CAP = false,
    NO_CAP_TELL = false,
    TELL_NO_MARK = false,
    NOTIFY_BESIDE_ROW = false,
    SEND_WHILE_LIMITED = false,
    MARK_STAYS = false,
    WAIT_IGNORES_LIMIT = false,
    STALE_GONE = false,
    READS = "none", DROPS = 0, PUSH_NO_FALLBACK = false, QUIET_DEATH_UNSEEN = false,
    LAND = false, LAND_BLOCKS_ON_SYNC = false, LAND_MARKS_EARLY = false, LAND_AFTER = false, LAND_PR_BLOCKS = false).*

  action traceInit = initWith(Map(1 -> "worker", 2 -> "worker", 3 -> "lead"), Map("lead" -> "term", "worker" -> "term"))
  action post(m: int): bool = by(rcpt.get(m), Post(m))
  action deliverPost(m: int): bool = by(rcpt.get(m), DeliverPost(m))
  action redeliver(r: str): bool = by(r, Redeliver(r))
  action deliverEnd(r: str): bool = by(r, DeliverEnd(r))
  action waitStart(r: str): bool = by(r, WaitStart(r))
  action waitTake(r: str): bool = by(r, WaitTake(r))
  action waitTimeout(r: str): bool = by(r, WaitTimeout(r))
  action waitPrint(r: str): bool = by(r, WaitPrint(r))
  action waitMark(r: str): bool = by(r, WaitMark(r))
  action inbox(r: str): bool = by(r, Inbox(r))
  action agentStop(r: str): bool = by(r, AgentStop(r))
  action agentTurn(r: str): bool = by(r, AgentTurn(r))
  action traceStep = {
    nondet r = R.oneOf()
    nondet m = M.oneOf()
    any {
      post(m), deliverPost(m), redeliver(r), deliverEnd(r), waitStart(r), waitTake(r), waitTimeout(r), waitPrint(r),
      waitMark(r), inbox(r), agentStop(r), agentTurn(r),
    }
  }
}
