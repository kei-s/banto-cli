// -*- mode: Bluespec; -*-
// WakeAsk: the instances of Wake (spec/Wake.qnt) for messages, the asks, the checks at Stop, the free slot, the
// usage limit and the SDK host's queue.
// spec/expect.txt lists what each gives; the defaults of every instance are in spec/Wake.qnt, above WakeBase. Why the
// instances are in files of their own: docs/decisions/20261227-split-wake-model-files.md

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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = -1, WRITER_SENDS = false, TICK_NO_UNREAD = false).* from "./Wake"
}

// every state with two messages, the writer's send (which may give nothing, for each message), a limit and one ask with
// one rewake (more rewakes and time-based reasons only make the search larger: the tick gives the messages first): an
// unread message wakes the banto within K_UNREAD steps, by the send, the idle report or the tick
module WakeUnread {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 1, K_ASK = -1, K_ALARM = -1,
    TIMED = Set(), LIMITS = 1, GENS = 0, ASK_WAKES_MAX = 1, HOLDS = 0, HELD_MAX = 3,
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
    K_UNREAD = 12, WRITER_SENDS = true, TICK_NO_UNREAD = false).* from "./Wake"
}

// broken: WakeUnread where the tick does not give the unread messages (the code before): one whose send failed on an
// idle SDK banto waits for a next change to idle that may never come. No limit, so that only UnreadWokenWithinK is
// about it
module WakeUnreadNoTick {
  import Wake(M = 1.to(2), A = Set(1), MISS = 2, DEATHS = 1, REWAKE_MAX = 1, K_ASK = -1, K_ALARM = -1,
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
    QHOLDS = 0, K_QEND = -1, QEND_NO_WAKE = false, QEND_NO_MARK = false, QEND_START_ANY = false,
    K_UNREAD = 12, WRITER_SENDS = true, TICK_NO_UNREAD = true).* from "./Wake"
}
