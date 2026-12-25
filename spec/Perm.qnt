// -*- mode: Bluespec; -*-
// Perm: a permission prompt of a lead, worker or reviewer that the user can answer on the screen (the ui role) as well
// as in the terminal: how its row of the table perms is opened, answered, returned and closed, and when the banto is
// told that nobody answers.
//
// Claude Code shows the prompt and starts the hook bnt hook permission at the same time. The hook opens a row with its
// private files and waits. bnt perm answer writes the user's answer into the row; the hook finds it, runs the checks of
// the pre-tool hook again and returns it. Whatever goes wrong, the hook returns nothing and the prompt stays in the
// terminal. A prompt of a child agent that runs in the background (the hook input has an agent_id) shows neither in the
// terminal nor in the hc status, and the turn of its parent ends while it waits, so those two never close its row.
//
// One agent terminal with two prompts (1 asked before 2). Actions and the Rust side they stand for. A name without a file
// is in src/perm.rs; "the hook" is src/hook/permission.rs:
//
// | action | Rust |
// |---|---|
// | Ask(p) | Claude Code asks; the hook (wait) passes the first checks and opens the row (open) |
// | ScreenAnswer(p, d) | bnt perm answer (answer): first the rows that no longer wait are closed (close_stale), then open -> allowed or denied |
// | TermYes(p), TermNo(p) | the user answers in the terminal; a no stops the hook (SIGTERM), and its row is closed by the hook or by the cleaner (Clean) |
// | Look(p) | the hook, each tick of the wait (Wait::over), a row without agent_id: the hc status of its terminal, blocked seen after the row opened, and then not blocked: close as terminal or auto-denied (stop_waiting) |
// | Return(p, ok) | the hook (Wait::give): the row is answered, pretool::decide runs again (ok: it does not deny); the answer is printed, or the deny of the check and the row closes as gate |
// | Finish(p) | the hook, after the output is flushed: mark delivered (mark_delivered), remove the private files (remove_files), end |
// | GiveUp(p) | the hook ends without an answer while the prompt waits: the time limit or the key turned off (Wait::stop: stop_waiting); it tells the banto in the same write if nobody did (permnotice::tell, ToldWhy::Ended) |
// | HookEnds(p) | the hook ends and prints nothing: its row was closed by another process, the agent is gone, or the job is held or done |
// | HookKilled(p) | the hook gets SIGKILL: nothing is written |
// | ToolDone(p) | bnt hook tool-done (PostToolUse, PostToolUseFailure; async, so it may come late; tool_done): one row of the same session, agent_id and hash: ran (mark_ran), or closed when it was open |
// | Stop | the Stop and UserPromptSubmit hooks: the open rows of the session without agent_id close as turn-ended |
// | Clean | the cleaner (clean), which any command may run: the rows that no longer wait are closed (close_stale), the files of settled rows go |
// | Sweep | permnotice::sweep, from the 60-second look of the watcher (src/hook.rs) and the tick of an Agent SDK banto (src/sdk.rs): Clean, and it tells the banto of the newest prompt whose hook went before it told (untold_lost, also a row that another command closed), while hc says the terminal is still blocked; the others get told_at (mark_covered) and no message |
// | Tell(p) | the hook, each tick of the wait (permnotice::due): nobody looks at the screen, or too long without an answer: one message to the banto (permnotice::tell: mark_told and permnotice::post in one write) |
// | Notify(p) | src/hook/prompt.rs record (Notification): nothing while a hook waits (live); else the notice of today (permnotice::post), unless the prompt was told (the mark that permnotice::post leaves); it sets told_at of the newest row whose hook went (mark_told) and of the others (mark_covered) |
// | HcMove | hc learns the status of the agent |
// | Watch | the screen starts or stops reading status (alarm::ui_seen, older than 30 s) |
// | AgentDies, JobEnds | the agent process ends; the job is held or done |
// | Tick | time passes (below) |
//
// Time: one Tick is about the 60 s between two sweeps. The hook looks every second and hc reports at once, so a Tick
// comes only when what the hook, hc and the watcher owe is done (Owed). A row is age 0 before it is 6 s old; LATE ticks
// stand for the 5 minutes without an answer.
//
// What the model assumes or leaves out:
// - hc shows the status the agent has now, never an older one after the next prompt opened (HC_LATE shows what that
//   guards). Two prompts of the main conversation: blocked until both are done, and the terminal shows the older first.
// - A child's prompt is not answered in the terminal while its hook waits. After the hook it may be (not known).
// - A child's prompt whose hook was killed: hc cannot say whether it waits, so nobody tells the banto, and
//   ToldWithinK does not cover it.
// - The countdown (told after 30 s, the same rule with a shorter time), the deny reason, the hash the user saw, the
//   texts, the scope job, and the cases in which the hook makes no row (the prompt is then as it was before).
// - mark_delivered and remove_files are one step: a hook that ends between them leaves files that Clean removes.
// - The wait of the lead for a blocked worker (Mail).
module Perm {
  // the child prompts (with agent_id) a run may have
  const SUBS: Set[Set[int]]
  // the two prompts may be the same call (tool and input)
  const SAMES: Set[bool]
  // the ticks without an answer after which the hook tells, and the bound of ToldWithinK
  const LATE: int
  const K: int

  // Broken variants
  // the hook returns the user's allow without running the checks of the pre-tool hook again
  const NO_GATE: bool
  // a hook that gives up (its time limit) prints an allow
  const ALLOW_AT_LIMIT: bool
  // the hc status closes the row of a child agent too
  const HC_CLOSES_CHILD: bool
  // Stop closes the row of a child agent too
  const STOP_CLOSES_CHILD: bool
  // a second answer replaces the first while the hook has not taken it
  const ANSWER_REPLACES: bool
  // the cleaner removes the files of a row as soon as it is answered
  const FILES_GO_EARLY: bool
  // the hook and the sweep do not look at told_at
  const TELL_NO_MARK: bool
  // the notice of the Notification hook neither looks at told_at nor sets it
  const NOTIFY_NO_MARK: bool
  // the hook decides once, 6 s after the prompt, whether to tell
  const TELL_LOOKS_ONCE: bool
  // the sweep tells only of rows it closes itself, not of one that another command closed as hook-gone before it
  const SWEEP_OWN_ONLY: bool
  // an answer closes the other rows of the terminal
  const ANSWER_CLOSES_ALL: bool
  // tool-done closes every open row of the call
  const TOOL_DONE_ALL: bool
  // tool-done looks only at delivered and open rows: one that comes after its own row was closed (or before its answer
  // was delivered) takes the open row of the next prompt for the same call
  const TOOL_DONE_LIVE_ONLY: bool
  // hc reports each change late and in order: not blocked (the first prompt was answered) can come after the next
  // prompt opened its row
  const HC_LATE: bool

  pure val P = 1.to(2)

  // the prompts of child agents; the two prompts are the same call
  var sub: Set[int]
  var same: bool
  // each prompt at the agent: "none", "wait", "ran" (the tool runs or ran; its tool-done is still to come), "done"
  // (tool-done came), "refused" (also: the agent is gone)
  var ask: int -> str
  // each row: "none", "open", "allowed", "denied", "taken" (delivered), "lost" (closed as hook-gone or undelivered),
  // "closed" (every other why)
  var row: int -> str
  // each hook process: "none", "wait", "ret" (it returned the answer and did not mark it delivered yet), "gone"
  var hook: int -> str
  // the private files are there; the hook saw blocked after the row opened (false again once the hook ended); ran_at is
  // set
  var files: int -> bool
  var seen: int -> bool
  var ran: int -> bool
  // the first answer on the screen: "none", "allowed", "denied" ("none" again once it was delivered)
  var first: int -> str
  // told_at is set; the messages to the banto (at most 2 are counted); the ticks the prompt waits unanswered and untold (a
  // message about another prompt of the terminal can set told_at too)
  var told: int -> bool
  var notices: int -> int
  var age: int -> int
  // hc says blocked; a "not blocked" is still on its way (HC_LATE only)
  var hc: bool
  var dip: bool
  // the screen reads status; the job is open; the agent runs
  var watching: bool
  var jobOpen: bool
  var alive: bool
  // history: an allow returned without the user's allow or against the checks; a waiting child's row closed by the hc
  // status or by Stop; a waiting row of the main conversation closed by them; a waiting row closed by the answer, or by
  // the tool-done, of the other prompt
  var badAllow: bool
  var badChild: bool
  var badMain: bool
  var badOther: bool

  def waits(p: int): bool = ask.get(p) == "wait"
  def isSub(p: int): bool = sub.contains(p)
  def answered(p: int): bool = Set("allowed", "denied").contains(row.get(p))
  def unsettled(p: int): bool = row.get(p) == "open" or answered(p)
  // the agent's status as hc should show it
  def blocked: bool = P.exists(p => waits(p) and not(isSub(p)))
  // the rows a tool-done of p can mean: the same session, agent_id and hash
  def sameCall(p: int): Set[int] = P.filter(q => q == p or (same and isSub(q) == isSub(p)))
  pure def least(s: Set[int]): int = s.fold(3, (m, x) => if (x < m) x else m)
  pure def newest(s: Set[int]): Set[int] = s.filter(x => s.forall(y => y <= x))

  // perm.rs stale, for one row: what close_stale makes of it
  def fresh(p: int): str =
    if (unsettled(p) and hook.get(p) == "gone") "lost"
    else if (row.get(p) == "open" and not(jobOpen)) "closed"
    else row.get(p)

  action keepKind = all { sub' = sub, same' = same }
  action keepRow = all { row' = row, files' = files, ran' = ran, first' = first }
  action keepTell = all { told' = told, notices' = notices, age' = age }
  action keepHc = all { hc' = hc, dip' = dip }
  action keepEnv = all { watching' = watching, jobOpen' = jobOpen, alive' = alive }
  action keepBad = all { badAllow' = badAllow, badChild' = badChild, badMain' = badMain, badOther' = badOther }

  // the prompt p of the agent is over: with HC_LATE, the "not blocked" it makes is on its way to hc
  def dipAfter(p: int): bool =
    dip or (HC_LATE and waits(p) and not(isSub(p)) and not(P.exists(q => q != p and waits(q) and not(isSub(q)))))

  pure def two(n: int): int = if (n >= 2) 2 else n + 1

  // a message to the banto about the prompts s
  action tellOf(s: Set[int]): bool = tellFor(s, s)
  // the same for s, and the other prompts of covered get told_at and no message
  action tellFor(s: Set[int], covered: Set[int]): bool = all {
    told' = P.mapBy(p => told.get(p) or covered.contains(p)),
    notices' = P.mapBy(p => if (s.contains(p)) two(notices.get(p)) else notices.get(p)),
    age' = P.mapBy(p => if (covered.contains(p)) 0 else age.get(p)),
  }

  action Ask(p: int): bool = all {
    alive, jobOpen,
    ask.get(p) == "none",
    P.forall(q => q < p implies ask.get(q) != "none"),
    ask' = ask.set(p, "wait"),
    row' = row.set(p, "open"),
    hook' = hook.set(p, "wait"),
    files' = files.set(p, true),
    ran' = ran, first' = first, seen' = seen,
    keepKind, keepTell, keepHc, keepEnv, keepBad,
  }

  // d: "allowed" or "denied"
  action ScreenAnswer(p: int, d: str): bool = {
    val others = if (ANSWER_CLOSES_ALL) P.filter(q => q != p and fresh(q) == "open") else Set()
    all {
      fresh(p) == "open" or (ANSWER_REPLACES and Set("allowed", "denied").contains(fresh(p)) and hook.get(p) == "wait"),
      row' = P.mapBy(q => if (q == p) d else if (others.contains(q)) "closed" else fresh(q)),
      first' = if (first.get(p) == "none") first.set(p, d) else first,
      badOther' = (badOther or others.exists(q => waits(q))),
      badAllow' = badAllow, badChild' = badChild, badMain' = badMain,
      ask' = ask, hook' = hook, files' = files, ran' = ran, seen' = seen,
      keepKind, keepTell, keepHc, keepEnv,
    }
  }

  // the terminal shows the older prompt of the main conversation first; a child's prompt can be there only after its hook
  def shown(p: int): bool = waits(p) and alive and (not(isSub(p)) or hook.get(p) == "gone")
    and P.forall(q => (q < p and isSub(q) == isSub(p)) implies not(waits(q)))

  action TermYes(p: int): bool = all {
    shown(p),
    ask' = ask.set(p, "ran"),
    hc' = hc, dip' = dipAfter(p),
    hook' = hook, seen' = seen,
    keepKind, keepRow, keepTell, keepEnv, keepBad,
  }

  action TermNo(p: int): bool = all {
    shown(p),
    ask' = ask.set(p, "refused"),
    hook' = hook.set(p, "gone"),
    hc' = hc, dip' = dipAfter(p),
    seen' = seen.set(p, false),
    keepKind, keepRow, keepTell, keepEnv, keepBad,
  }

  action Look(p: int): bool = all {
    hook.get(p) == "wait",
    unsettled(p),
    not(isSub(p)) or HC_CLOSES_CHILD,
    if (hc) all {
      not(seen.get(p)),
      seen' = seen.set(p, true),
      row' = row, hook' = hook, badChild' = badChild, badMain' = badMain,
    } else all {
      seen.get(p),
      seen' = seen.set(p, false),
      row' = row.set(p, "closed"),
      hook' = hook.set(p, "gone"),
      badChild' = (badChild or (isSub(p) and waits(p))),
      badMain' = (badMain or (not(isSub(p)) and waits(p))),
    },
    ask' = ask, files' = files, ran' = ran, first' = first,
    badAllow' = badAllow, badOther' = badOther,
    keepKind, keepTell, keepHc, keepEnv,
  }

  // ok: the checks of the pre-tool hook, run again, do not deny the call. An answer that comes after the prompt was
  // answered in the terminal is ignored by the agent
  action Return(p: int, ok: bool): bool = {
    val pass = ok or NO_GATE
    val allow = row.get(p) == "allowed" and pass
    all {
      hook.get(p) == "wait",
      answered(p),
      ask' = if (waits(p)) ask.set(p, if (allow) "ran" else "refused") else ask,
      hook' = hook.set(p, if (row.get(p) == "denied" or pass) "ret" else "gone"),
      row' = if (row.get(p) == "denied" or pass) row else row.set(p, "closed"),
      badAllow' = (badAllow or (allow and (first.get(p) != "allowed" or not(ok)))),
      badChild' = badChild, badMain' = badMain, badOther' = badOther,
      hc' = hc, dip' = dipAfter(p),
      files' = files, ran' = ran, first' = first, seen' = if (row.get(p) == "denied" or pass) seen else seen.set(p, false),
      keepKind, keepTell, keepEnv,
    }
  }

  action Finish(p: int): bool = all {
    hook.get(p) == "ret",
    row' = if (answered(p)) row.set(p, "taken") else row,
    files' = files.set(p, false),
    hook' = hook.set(p, "gone"),
    ask' = ask, ran' = ran, first' = first.set(p, "none"), seen' = seen.set(p, false),
    keepKind, keepTell, keepHc, keepEnv, keepBad,
  }

  action GiveUp(p: int): bool = all {
    hook.get(p) == "wait",
    row.get(p) == "open",
    alive, jobOpen,
    row' = row.set(p, "closed"),
    hook' = hook.set(p, "gone"),
    ask' = if (ALLOW_AT_LIMIT and waits(p)) ask.set(p, "ran") else ask,
    badAllow' = (badAllow or ALLOW_AT_LIMIT),
    badChild' = badChild, badMain' = badMain, badOther' = badOther,
    tellOf(if (not(told.get(p)) or TELL_NO_MARK) Set(p) else Set()),
    files' = files, ran' = ran, first' = first, seen' = seen.set(p, false),
    keepKind, keepHc, keepEnv,
  }

  // an answered row of a job that ended is still returned (perm.rs stale)
  action HookEnds(p: int): bool = all {
    hook.get(p) == "wait",
    not(unsettled(p)) or not(alive) or (row.get(p) == "open" and not(jobOpen)),
    row' = if (unsettled(p)) row.set(p, "closed") else row,
    hook' = hook.set(p, "gone"),
    ask' = ask, files' = files, ran' = ran, first' = first, seen' = seen.set(p, false),
    keepKind, keepTell, keepHc, keepEnv, keepBad,
  }

  action HookKilled(p: int): bool = all {
    Set("wait", "ret").contains(hook.get(p)),
    hook' = hook.set(p, "gone"),
    ask' = ask, seen' = seen.set(p, false),
    keepKind, keepRow, keepTell, keepHc, keepEnv, keepBad,
  }

  // one tool-done settles one row of the call: the oldest one that does not wait for an answer any more and has no
  // ran_at, else the oldest open one
  action ToolDone(p: int): bool = {
    val over = sameCall(p).filter(q => not(ran.get(q)) and row.get(q) != "none" and row.get(q) != "open"
      and (not(TOOL_DONE_LIVE_ONLY) or row.get(q) == "taken"))
    val open = sameCall(p).filter(q => row.get(q) == "open")
    val one = if (over != Set()) Set(least(over)) else if (open != Set()) Set(least(open)) else Set()
    val hit = if (TOOL_DONE_ALL) one.union(open) else one
    all {
      ask.get(p) == "ran",
      ask' = ask.set(p, "done"),
      ran' = P.mapBy(q => ran.get(q) or hit.contains(q)),
      row' = P.mapBy(q => if (hit.contains(q) and row.get(q) == "open") "closed" else row.get(q)),
      badOther' = (badOther or hit.exists(q => row.get(q) == "open" and waits(q))),
      badAllow' = badAllow, badChild' = badChild, badMain' = badMain,
      hook' = hook, files' = files, first' = first, seen' = seen,
      keepKind, keepTell, keepHc, keepEnv,
    }
  }

  // the turn of the main conversation ends: none of its prompts waits; a child's may
  action Stop = {
    val hit = P.filter(p => row.get(p) == "open" and (not(isSub(p)) or STOP_CLOSES_CHILD))
    all {
      alive,
      not(blocked),
      hit != Set(),
      row' = P.mapBy(p => if (hit.contains(p)) "closed" else row.get(p)),
      badChild' = (badChild or hit.exists(p => isSub(p) and waits(p))),
      badMain' = (badMain or hit.exists(p => not(isSub(p)) and waits(p))),
      badAllow' = badAllow, badOther' = badOther,
      ask' = ask, hook' = hook, files' = files, ran' = ran, first' = first, seen' = seen,
      keepKind, keepTell, keepHc, keepEnv,
    }
  }

  action cleanRows = all {
    row' = P.mapBy(p => fresh(p)),
    files' = P.mapBy(p => files.get(p) and (
      if (FILES_GO_EARLY) fresh(p) == "open" else Set("open", "allowed", "denied").contains(fresh(p)))),
  }
  def cleanDue: bool = P.exists(p => fresh(p) != row.get(p)
    or (files.get(p) and (Set("taken", "lost", "closed").contains(row.get(p)) or (FILES_GO_EARLY and answered(p)))))

  action Clean = all {
    cleanDue,
    cleanRows,
    ask' = ask, hook' = hook, ran' = ran, first' = first, seen' = seen,
    keepKind, keepTell, keepHc, keepEnv, keepBad,
  }

  // the prompts the sweep covers with one message, about the newest one: the hook went before it told, and hc says that the terminal is blocked
  def sweepTells: Set[int] = P.filter(p =>
    fresh(p) == "lost" and not(isSub(p)) and hc and jobOpen
      and (not(told.get(p)) or (TELL_NO_MARK and notices.get(p) < 2))
      and (not(SWEEP_OWN_ONLY) or row.get(p) != "lost"))

  action Sweep = all {
    sweepTells != Set(),
    cleanRows,
    tellFor(newest(sweepTells), sweepTells),
    ask' = ask, hook' = hook, ran' = ran, first' = first, seen' = seen,
    keepKind, keepHc, keepEnv, keepBad,
  }

  // the hook tells: nobody looks at the screen and the prompt is 6 s old, or LATE ticks without an answer
  def tellDue(p: int): bool =
    hook.get(p) == "wait" and row.get(p) == "open" and alive and jobOpen
      and (not(told.get(p)) or (TELL_NO_MARK and notices.get(p) < 2))
      and (if (TELL_LOOKS_ONCE) age.get(p) == 1 and not(watching)
        else (age.get(p) >= 1 and not(watching)) or age.get(p) >= LATE or (TELL_NO_MARK and told.get(p)))

  action Tell(p: int): bool = all {
    tellDue(p),
    tellOf(Set(p)),
    ask' = ask, hook' = hook, seen' = seen,
    keepKind, keepRow, keepHc, keepEnv, keepBad,
  }

  // the terminal shows a prompt of the main conversation with no hook that waits (its hook went): one message, about the
  // newest prompt whose hook went before anybody told, and it covers the others
  action Notify(p: int): bool = all {
    shown(p), not(isSub(p)),
    hook.get(p) == "gone",
    val covered = P.filter(q => q == p or (fresh(q) == "lost" and not(isSub(q)) and jobOpen and not(told.get(q))))
    if (NOTIFY_NO_MARK) all {
      notices.get(p) < 2,
      told' = told, notices' = notices.set(p, two(notices.get(p))), age' = age,
    } else all {
      not(told.get(p)),
      tellFor(newest(covered), covered),
    },
    ask' = ask, hook' = hook, seen' = seen,
    keepKind, keepRow, keepHc, keepEnv, keepBad,
  }

  def hcDue: bool = dip or hc != blocked
  action HcMove = all {
    hcDue,
    hc' = if (dip) false else blocked,
    dip' = false,
    ask' = ask, hook' = hook, seen' = seen,
    keepKind, keepRow, keepTell, keepEnv, keepBad,
  }

  action Watch = all {
    watching' = not(watching),
    jobOpen' = jobOpen, alive' = alive,
    ask' = ask, hook' = hook, seen' = seen,
    keepKind, keepRow, keepTell, keepHc, keepBad,
  }

  action AgentDies = all {
    alive,
    alive' = false,
    ask' = P.mapBy(p => if (waits(p)) "refused" else ask.get(p)),
    watching' = watching, jobOpen' = jobOpen,
    hook' = hook, seen' = seen,
    keepKind, keepRow, keepTell, keepHc, keepBad,
  }

  action JobEnds = all {
    jobOpen,
    jobOpen' = false,
    watching' = watching, alive' = alive,
    ask' = ask, hook' = hook, seen' = seen,
    keepKind, keepRow, keepTell, keepHc, keepBad,
  }

  // a prompt that waits with no answer on its way to it, of which the banto was not told. A child's prompt counts only
  // while its hook waits (the head comment)
  def unseen(p: int): bool = waits(p) and alive and jobOpen and not(told.get(p)) and notices.get(p) == 0
    and not(answered(p) and hook.get(p) == "wait") and (not(isSub(p)) or hook.get(p) == "wait")

  // what hc, the hooks and the watcher do before the next tick; each is a step that can happen now
  def Owed: bool = hcDue or P.exists(p => tellDue(p)) or sweepTells != Set()

  action Tick = all {
    not(Owed),
    P.exists(p => unseen(p) and age.get(p) <= K),
    age' = P.mapBy(p => if (not(unseen(p))) 0 else if (age.get(p) > K) K + 1 else age.get(p) + 1),
    told' = told, notices' = notices,
    ask' = ask, hook' = hook, seen' = seen,
    keepKind, keepRow, keepHc, keepEnv, keepBad,
  }

  action initWith(s: Set[int], twin: bool): bool = all {
    sub' = s,
    same' = twin,
    ask' = P.mapBy(p => "none"),
    row' = P.mapBy(p => "none"),
    hook' = P.mapBy(p => "none"),
    files' = P.mapBy(p => false),
    seen' = P.mapBy(p => false),
    ran' = P.mapBy(p => false),
    first' = P.mapBy(p => "none"),
    told' = P.mapBy(p => false),
    notices' = P.mapBy(p => 0),
    age' = P.mapBy(p => 0),
    hc' = false,
    dip' = false,
    watching' = true,
    jobOpen' = true,
    alive' = true,
    badAllow' = false,
    badChild' = false,
    badMain' = false,
    badOther' = false,
  }

  action init = {
    nondet s = SUBS.oneOf()
    nondet twin = SAMES.oneOf()
    initWith(s, twin)
  }

  action AnyAnswer(p: int): bool = {
    nondet d = Set("allowed", "denied").oneOf()
    ScreenAnswer(p, d)
  }
  action AnyReturn(p: int): bool = {
    nondet ok = Set(false, true).oneOf()
    Return(p, ok)
  }

  action step = {
    nondet p = P.oneOf()
    any {
      Ask(p), AnyAnswer(p), TermYes(p), TermNo(p), Look(p), AnyReturn(p), Finish(p), GiveUp(p), HookEnds(p),
      HookKilled(p), ToolDone(p), Stop, Clean, Sweep, Tell(p), Notify(p), HcMove, Watch, AgentDies, JobEnds, Tick,
    }
  }

  // ---- properties ----
  // 1. an allow is returned only for a row the user allowed, when the checks of the pre-tool hook pass again
  val AllowOnlyByUser = not(badAllow)
  // 2. the row of a child agent that waits is not closed by the hc status or by the Stop of its parent
  val ChildStaysOpen = not(badChild)
  // 2a. they close a row of the main conversation only when its prompt does not wait any more
  val MainClosedWhenOver = not(badMain)
  // 3. the first answer wins and is never replaced
  val FirstAnswerWins = P.forall(p => answered(p) implies row.get(p) == first.get(p))
  // 4. the private files are there while the row is open, and after the answer until the hook returned it (a closed row
  // is not returned)
  val FilesUntilReturned = P.forall(p => (unsettled(p) and hook.get(p) != "ret") implies files.get(p))
  // 5. the banto is told at most once of a prompt: by the hook, the sweep or the Notification hook
  val ToldOnce = P.forall(p => notices.get(p) <= 1)
  // 6. the banto is told of a prompt that nobody answers within K ticks
  val ToldWithinK = P.forall(p => age.get(p) <= K)
  // 7. the answer of one prompt, and the tool-done that follows it, leave the row of the other one open while it waits
  val OtherStaysOpen = not(badOther)

  val Safety = AllowOnlyByUser and ChildStaysOpen and MainClosedWhenOver and FirstAnswerWins and FilesUntilReturned
    and ToldOnce and OtherStaysOpen
  // the explicit search checks the safety properties again in every reachable state
  val Bounded = Safety and ToldWithinK

  val TypeOK = all {
    sub.in(SUBS),
    same.in(SAMES),
    ask.in(setOfMaps(P, Set("none", "wait", "ran", "done", "refused"))),
    row.in(setOfMaps(P, Set("none", "open", "allowed", "denied", "taken", "lost", "closed"))),
    hook.in(setOfMaps(P, Set("none", "wait", "ret", "gone"))),
    files.in(setOfMaps(P, Set(false, true))),
    seen.in(setOfMaps(P, Set(false, true))),
    ran.in(setOfMaps(P, Set(false, true))),
    first.in(setOfMaps(P, Set("none", "allowed", "denied"))),
    told.in(setOfMaps(P, Set(false, true))),
    notices.in(setOfMaps(P, 0.to(2))),
    age.in(setOfMaps(P, 0.to(K + 1))),
    hc.in(Set(false, true)),
    dip.in(Set(false, true)),
    watching.in(Set(false, true)),
    jobOpen.in(Set(false, true)),
    alive.in(Set(false, true)),
    badAllow.in(Set(false, true)),
    badChild.in(Set(false, true)),
    badMain.in(Set(false, true)),
    badOther.in(Set(false, true)),
  }

  val Lemmas = all {
    // a prompt not asked yet has nothing; the prompts are asked in order
    P.forall(p => (ask.get(p) == "none") == (row.get(p) == "none")),
    P.forall(p => (ask.get(p) == "none") == (hook.get(p) == "none")),
    P.forall(p => ask.get(p) == "none" implies (first.get(p) == "none" and not(ran.get(p)) and not(seen.get(p)))),
    ask.get(1) == "none" implies ask.get(2) == "none",
    // an open row has no answer yet; a hook that returned still has its answered row
    P.forall(p => row.get(p) == "open" implies first.get(p) == "none"),
    P.forall(p => hook.get(p) == "ret" implies answered(p)),
    P.forall(p => unsettled(p) implies files.get(p)),
    P.forall(p => Set("taken", "lost").contains(row.get(p)) implies hook.get(p) == "gone"),
    // told_at is set with a message about the prompt, or with one about a later prompt of the main conversation that
    // covers it
    P.forall(p => notices.get(p) > 0 implies told.get(p)),
    P.forall(p => (told.get(p) and notices.get(p) == 0) implies
      (not(isSub(p)) and P.exists(q => q > p and not(isSub(q)) and notices.get(q) > 0))),
    // blocked is seen only for the main conversation; a prompt seen blocked is over once hc does not say blocked
    P.forall(p => seen.get(p) implies not(isSub(p))),
    P.forall(p => (seen.get(p) and not(hc)) implies not(waits(p))),
    not(dip),
    // a gone agent waits for nothing
    not(alive) implies P.forall(p => not(waits(p))),
    // ran_at is set by a tool-done: the one of the prompt itself, or the one of the other prompt for the same call
    P.forall(p => ran.get(p) implies sameCall(p).exists(q => ask.get(q) == "done")),
    // a row still open whose tool ran was answered in the terminal, after the older prompt for the same call
    P.forall(p => P.forall(q => (q < p and sameCall(p).contains(q) and ask.get(p) == "ran" and row.get(p) == "open")
      implies not(waits(q)))),
  }

  val Ind = TypeOK and Lemmas and Safety
}

// ---- the instances (spec/expect.txt lists what each gives) ----
// Two prompts, each of the main conversation or of a child agent, with the same call or not

// the safety properties (the inductive invariant Ind)
module PermBase {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*

  // the later prompt is allowed on the screen first: the older one stays open and is answered after it
  run laterAnsweredFirstTest =
    initWith(Set(), false)
      .then(Ask(1)).then(Ask(2))
      .then(ScreenAnswer(2, "allowed"))
      .then(Return(2, true)).then(Finish(2)).then(ToolDone(2))
      .expect(row.get(2) == "taken" and ran.get(2) and row.get(1) == "open" and Safety)
      .then(ScreenAnswer(1, "denied"))
      .then(Return(1, true)).then(Finish(1))
      .expect(ask.get(1) == "refused" and row.get(1) == "taken" and not(files.get(1)) and Safety)

  // the checks of the pre-tool hook deny the call that the user allowed: the deny wins
  run gateWinsTest =
    initWith(Set(), false)
      .then(Ask(1))
      .then(ScreenAnswer(1, "allowed"))
      .then(Return(1, false))
      .expect(ask.get(1) == "refused" and row.get(1) == "closed" and hook.get(1) == "gone" and Safety)

  // a yes in the terminal: the hook saw blocked, then not blocked, and closes the row; a late answer is refused
  run terminalYesClosesTest =
    initWith(Set(), false)
      .then(Ask(1)).then(HcMove).then(Look(1))
      .then(TermYes(1)).then(HcMove).then(Look(1))
      .expect(row.get(1) == "closed" and hook.get(1) == "gone" and Safety)
      .then(ScreenAnswer(1, "denied"))
      .fail()

  // the turn of the parent ends: the child's row stays open and its answer is returned
  run childOutlivesStopTest =
    initWith(Set(2), false)
      .then(Ask(1)).then(Ask(2))
      .then(TermYes(1)).then(Stop)
      .expect(row.get(1) == "closed" and row.get(2) == "open" and Safety)
      .then(ScreenAnswer(2, "allowed"))
      .then(Return(2, true))
      .expect(ask.get(2) == "ran" and Safety)

  // the hook is killed and another command closes its row first: the sweep still tells, once
  run sweepTellsTest =
    initWith(Set(), false)
      .then(Ask(1)).then(HcMove).then(HookKilled(1)).then(Clean)
      .expect(row.get(1) == "lost" and notices.get(1) == 0)
      .then(Sweep)
      .expect(notices.get(1) == 1 and Safety)
      .then(Notify(1))
      .fail()

  // the user refused a prompt in the terminal and the next hook was killed: one message, about the newer prompt
  run sweepTellsOnceForManyTest =
    initWith(Set(), false)
      .then(Ask(1)).then(TermNo(1)).then(Ask(2)).then(HcMove).then(HookKilled(2))
      .then(Sweep)
      .expect(notices == Map(1 -> 0, 2 -> 1) and told.get(1) and sweepTells == Set() and Safety)

  // the screen is closed while the prompt waits: the hook tells at the next tick
  run toldWhenNobodyLooksTest =
    initWith(Set(1), false)
      .then(Ask(1)).then(Tick).then(Watch).then(Tell(1))
      .expect(notices.get(1) == 1 and row.get(1) == "open" and Safety)
}

// every reachable state, with the bound of the notice: both prompts of the main conversation, the later one of a child
// agent, or both. Two different calls: the same call twice changes only which row a tool-done settles, and the inductive
// check above has it, as it has a child's prompt before one of the main conversation
module PermAll {
  import Perm(SUBS = Set(Set(), Set(2), Set(1, 2)), SAMES = Set(false), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

// broken variants: each must break its property
module PermNoGate {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = true, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermAllowAtLimit {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = true, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermHcClosesChild {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = true, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermStopClosesChild {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = true,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermAnswerReplaces {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = true, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermFilesGoEarly {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = true, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermTellNoMark {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = true,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermNotifyNoMark {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = true, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermTellLooksOnce {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = true, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermSweepOwnOnly {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = true,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermAnswerClosesAll {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = true, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermToolDoneAll {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = true, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = false).*
}

module PermToolDoneLiveOnly {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = true,
    HC_LATE = false).*
}

module PermHcLate {
  import Perm(SUBS = Set(Set(), Set(1), Set(2), Set(1, 2)), SAMES = Set(false, true), LATE = 2, K = 2,
    NO_GATE = false, ALLOW_AT_LIMIT = false, HC_CLOSES_CHILD = false, STOP_CLOSES_CHILD = false,
    ANSWER_REPLACES = false, FILES_GO_EARLY = false, TELL_NO_MARK = false,
    NOTIFY_NO_MARK = false, TELL_LOOKS_ONCE = false, SWEEP_OWN_ONLY = false,
    ANSWER_CLOSES_ALL = false, TOOL_DONE_ALL = false, TOOL_DONE_LIVE_ONLY = false,
    HC_LATE = true).*
}
