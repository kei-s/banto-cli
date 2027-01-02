// -*- mode: Bluespec; -*-
// ApprovalOff: the instances of ApprovalModel (spec/ApprovalModel.qnt) about an auto-merge whose ground ended (the approval was
// withdrawn, bnt go off, the job ended without success), and about the content that an approval was asked for.
// spec/expect.txt lists what each gives. The design: docs/decisions/20270102-auto-merge-off-when-its-ground-ends.md

// every state of a merge that needs the approval, with two answers that may approve it: any step of bnt automerge enable, a
// withdrawal, the end of the job, a gh that fails and a process that dies, in any order
module ApprovalOffAsk {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = true, STEP_DIES = true, ABORT = true, K_OFF = 5,
    HOLES = Set()).* from "./ApprovalModel"
}

// the same with one answer and a bnt sync that turns auto-merge on again at a new head
module ApprovalOffSync {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable", "sync"), GH_FAILS = true, STEP_DIES = true, ABORT = true, K_OFF = 5,
    HOLES = Set()).* from "./ApprovalModel"
}

// the same for a merge that needs no approval until the user says "ask about everything" (bnt go off and its sweep)
module ApprovalOffGo {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = true, STEP_DIES = true, ABORT = true, K_OFF = 5,
    HOLES = Set()).* from "./ApprovalModel"
}

// the same user and a bnt sync that turns auto-merge on again at a new head: bnt go off, a withdrawal and a gh that fails at
// any point of it
module ApprovalOffGoSync {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable", "sync"), GH_FAILS = true, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set()).* from "./ApprovalModel"
}

// The code before docs/decisions/20270102-auto-merge-off-when-its-ground-ends.md, with one failure each (the four holes are on
// in all of them, and the failure branch picks the one that shows).
// The approval is withdrawn between its read and the ledger write of bnt automerge enable
module ApprovalOffInEnable {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set("no-intent", "no-reread", "no-retry", "abort-keeps-auto")).* from "./ApprovalModel"
}

// it is withdrawn while bnt sync turns auto-merge on again
module ApprovalOffInSync {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("sync"), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set("no-intent", "no-reread", "no-retry", "abort-keeps-auto")).* from "./ApprovalModel"
}

// gh fails at the withdrawal, and nobody tries again
module ApprovalOffGhFails {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = true, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set("no-intent", "no-reread", "no-retry", "abort-keeps-auto")).* from "./ApprovalModel"
}

// the process dies between its gh call and its ledger write, so the ledger never has auto-merge on
module ApprovalOffStepDies {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = false, STEP_DIES = true, ABORT = false, K_OFF = 5,
    HOLES = Set("no-intent", "no-reread", "no-retry", "abort-keeps-auto")).* from "./ApprovalModel"
}

// the job ends without success, and auto-merge stays on
module ApprovalOffAbortKeeps {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = true, K_OFF = 5,
    HOLES = Set("no-intent", "no-reread", "no-retry", "abort-keeps-auto")).* from "./ApprovalModel"
}

// gh fails in the sweep of bnt go off, and nobody tries again
module ApprovalOffSweepFails {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = true, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set("no-intent", "no-reread", "no-retry", "abort-keeps-auto")).* from "./ApprovalModel"
}

// Broken variants of the design itself.
// A turn-off ends the intent of a process that still runs; its gh call comes later, and it dies before its ledger write
module ApprovalOffEndsIntent {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = false, STEP_DIES = true, ABORT = false, K_OFF = 5,
    HOLES = Set("ends-live-intent")).* from "./ApprovalModel"
}

// a merge step dies with auto-merge on and before its record; the next one ends both intents after its own gh call failed
module ApprovalOffEndsUnsure {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = true, STEP_DIES = true, ABORT = false, K_OFF = 5,
    HOLES = Set("ends-unsure")).* from "./ApprovalModel"
}

// the background reader looks after its gh call whether that process is dead: the process turned auto-merge on and died in
// between
module ApprovalOffLooksLate {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = true, STEP_DIES = true, ABORT = false, K_OFF = 5,
    HOLES = Set("looks-late")).* from "./ApprovalModel"
}

// the background reader clears the record of an auto-merge that was turned on, with a new approval, after its gh call
module ApprovalOffClearsNewer {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set("enable"), GH_FAILS = true, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set("clears-newer")).* from "./ApprovalModel"
}

// the background reader counts two failures with a call that worked between them as two in a row
module ApprovalOffToldSticks {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = true, STEP_DIES = false, ABORT = false, K_OFF = 5,
    HOLES = Set("told-sticks")).* from "./ApprovalModel"
}

// The two checks of content, as in the code before.
// A question was posted before the PR, and its answer approves what the PR has by then
module ApprovalOldQuestion {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1,
    HOLES = Set("old-question")).* from "./ApprovalModel"
}

// the same with no PR at all (bnt merge --to-base)
module ApprovalOldQuestionNoPr {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1,
    HOLES = Set("old-question")).* from "./ApprovalModel"
}

// bnt cleanup --discard removes the uncommitted work of a merged task without the approval
module ApprovalDiscardDirty {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("discard")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1,
    HOLES = Set("discard-dirty")).* from "./ApprovalModel"
}
