// -*- mode: Bluespec; -*-
// Approval: the instances of ApprovalModel (spec/ApprovalModel.qnt: the behavior, the properties and the inductive check),
// less those of an auto-merge whose ground ended (spec/ApprovalOff.qnt). spec/expect.txt lists what each gives. Why they are in
// files of their own: docs/decisions/20270102-auto-merge-off-when-its-ground-ends.md

// every reachable state with two answers of pr or merge (install reads no head; the inductive check has it): the
// safety properties again and the merge against what the user saw. One search of them all took too long, so it is four
// (docs/decisions/20261204-spec-split-heavy-instances.md), split by the --approve values the answers carry: the kinds
// of an answer never change once it is posted, so every state is in one of them (the states before answer 1 is
// posted, and before answer 2 for the three that start with pr, are in more than one)
module ApprovalAllNoPr {
  import ApprovalModel(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()) as A from "./ApprovalModel"
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set(), Set("merge")), 2 -> Set(Set(), Set("pr"), Set("merge"))))
  val Bounded = A::Bounded
}

module ApprovalAllPrNone {
  import ApprovalModel(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()) as A from "./ApprovalModel"
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set("pr")), 2 -> Set(Set())))
  val Bounded = A::Bounded
}

module ApprovalAllPrPr {
  import ApprovalModel(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()) as A from "./ApprovalModel"
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set("pr")), 2 -> Set(Set("pr"))))
  val Bounded = A::Bounded
}

module ApprovalAllPrMerge {
  import ApprovalModel(NANS = 2, HEADS = 3, PUSHES = 1, REWINDS = 1,
    GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()) as A from "./ApprovalModel"
  action init = A::init
  action step = A::stepPlan(Map(1 -> Set(Set("pr")), 2 -> Set(Set("merge"))))
  val Bounded = A::Bounded
}

// every reachable state with questions that show a head and ask for kinds, two answers of pr or merge, two heads: the
// merge against the head the question showed (the big search above has no questions, so it stays as it was)
module ApprovalQuestions {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// every reachable state for a config that does not ask for the merge approval: enabling, sync and merge --to-base go
// without one, only at a head whose integration verify passed. One answer (pr, or pr and a merge approval that nothing
// needs; its withdrawal turns auto-merge off) keeps the search small
module ApprovalNoAsk {
  import ApprovalModel(NANS = 1, HEADS = 3, PUSHES = 1, REWINDS = 1, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = true, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// a head may hit an exception, without and with the ask of the config: a head with a hit needs the user's approval,
// also with a delegation, and a head without one goes on as the config says
module ApprovalHitNoAsk {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = true, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalHitAsk {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = true, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the config does not ask for the merge approval, and the user says "ask about everything" at any time, also between the gh
// call of a merge step and its ledger write: after that only an approval of the user merges. Two answers at one head here,
// one answer and a sync (that may wait) in the next one: together in one search they took four minutes
module ApprovalAskAll {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalAskAllSync {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// broken variants: each must break its property
module ApprovalReadWithdrawn {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = true, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalUseUp {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = true, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalNoCarryCheck {
  import ApprovalModel(NANS = 2, HEADS = 3, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = true, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalToBaseByTime {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = true, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalLeadPushOpen {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 1, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = true,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalInstallNoMergeCheck {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge"), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = true, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalInstallReadsWithdrawn {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge"), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = true, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalUiApproves {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 1, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = true,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalWithdrawKeepsAuto {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = true, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalDoneNotWithdrawn {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = true,
    SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalMergeUnseen {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = true, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalTextNoRecord {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = true, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalDelegNoRecheck {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = true,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = true,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the merge approval is bound to the PR head at answer time, not to the head the question showed
module ApprovalHeadByAnswerTime {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = true, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// an answer by the user's route carries a kind the question did not ask for
module ApprovalExtraKinds {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = true, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = true, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the install gate installs any SHA
module ApprovalInstallAnySha {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("install")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = true, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

module ApprovalEnableErrorLost {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = true,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// a land turns auto-merge on without the approval gate
module ApprovalLandSkipsGate {
  import ApprovalModel(NANS = 2, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = true, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// a child the check missed (started from a script file or a string built at run time) runs an always-ask tool outside
// the gate: the same limit as the word match of the guard (src/pretool.rs)
module ApprovalChildUngated {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = true, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the pre-tool hook answers allow for an approved guard hit before the other checks
module ApprovalAllowSkipsChecks {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = true, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// sync tries again to turn auto-merge on without a new look at the approval, which was withdrawn while it waited
module ApprovalRetryNoReread {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = true, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the same for a delegated approval: the delegation stopped covering the job while sync waited
module ApprovalRetryNoRecheck {
  import ApprovalModel(NANS = 2, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = true,
    SYNC_RETRY = true, RETRY_NO_REREAD = true, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// an allow of a permission prompt counts as an approval of an always-ask category
module ApprovalPermApproves {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set(), Set("ask")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = true, PERM_APPROVES = true,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// without the ask, automerge enable does not look at the integration verify (the code before this check)
module ApprovalNoAskUnverified {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = true, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the readers of the JSON version are compared only at the final (the code before
// docs/decisions/20261227-checks-right-before-merge.md): a merge step goes on while a reader is behind
module ApprovalReadersAtFinal {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = true, ENABLE_UNVERIFIED = false, READERS = true, READERS_AT_FINAL = true,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// the config does not ask, and a hit asks nobody (the code before src/mergeask.rs)
module ApprovalHitUnasked {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = true, HITS_UNASKED = true, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// without the ask, sync turns auto-merge on again at the head it pushed and writes no go for it
module ApprovalSyncNoGo {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = true, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// a merge step that ran at the same time as bnt go off writes its go without a new look at the state
module ApprovalAskAllNoReread {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = true,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// bnt go off could not turn auto-merge off, and the lead puts the job on hold all the same
module ApprovalHoldNoLook {
  import ApprovalModel(NANS = 1, HEADS = 1, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = false, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = true, GO_NO_REREAD = false,
    OPEN_Q = false, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = true,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// every reachable state of a merge that needs no approval, with a question of the job that may open and be answered at
// any moment
module ApprovalOpenQuestion {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = true, OPEN_Q_IGNORED = false, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}

// broken variant: a merge step that needs no approval goes on while a question of the job is open
module ApprovalOpenQuestionIgnored {
  import ApprovalModel(NANS = 1, HEADS = 2, PUSHES = 0, REWINDS = 0, GRANTS = Set(Set("pr"), Set("pr", "merge")),
    READ_WITHDRAWN = false, USE_UP = false, NO_CARRY_CHECK = false, TO_BASE_BY_TIME = false, LEAD_PUSH_OPEN = false,
    WITHDRAW_KEEPS_AUTO = false, INSTALL_NO_MERGE_CHECK = false, INSTALL_READS_WITHDRAWN = false, UI_APPROVES = false,
    DONE_NOT_WITHDRAWN = false, SYNC_CHANGES_LINES = false, TEXT_NO_RECORD = false, DELEG_NO_RECHECK = false,
    HEAD_BY_ANSWER_TIME = false, EXTRA_KINDS = false, INSTALL_ANY_SHA = false, ENABLE_ERROR_LOST = false,
    CHILD_UNGATED = false, LAND_SKIPS_GATE = false, ALLOW_SKIPS_CHECKS = false, QUESTIONS = false, SCOPE_CAN_END = false,
    SYNC_RETRY = true, RETRY_NO_REREAD = false, PERMS = false, PERM_APPROVES = false,
    ASKS_MERGE = false, ENABLE_UNVERIFIED = false, READERS = false, READERS_AT_FINAL = false,
    EXCEPTIONS = false, HITS_UNASKED = false, SYNC_NO_GO = false, ASK_ALL = false, GO_NO_REREAD = false,
    OPEN_Q = true, OPEN_Q_IGNORED = true, HOLD_NO_LOOK = false,
    SPLIT = Set(), GH_FAILS = false, STEP_DIES = false, ABORT = false, K_OFF = -1, HOLES = Set()).* from "./ApprovalModel"
}
