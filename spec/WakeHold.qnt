// -*- mode: Bluespec; -*-
// WakeHold: the instances of Wake (spec/Wake.qnt) for the held PR, the alarms and failed turns, the backlog hold
// and the queue hold.
// spec/expect.txt lists what each gives; the defaults of every instance are in spec/Wake.qnt, above WakeBase. Why the
// instances are in files of their own: docs/decisions/20261227-split-wake-model-files.md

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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 2, K_QEND = 24, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 2, K_QEND = 24, QEND_NO_WAKE = true, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 2, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = true, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 2, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = true,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
}
