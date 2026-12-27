//! Failures: the exit code, the reason word for `--json`, and the one-line fix that every failure prints.

use std::fmt;

use crate::names::{self, BIN};

/// The exit code of a failure (shared by every subcommand).
///
/// 9 is skipped on purpose: hc exits 9 when it is blocked, and the two must not be confused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    /// A bug in `bnt`.
    Internal,
    /// Wrong usage.
    Usage,
    /// The context is not decided (role, job, binding, ledger version).
    Context,
    /// The state change is not allowed.
    Transition,
    /// A guard is not met (unread messages, a format violation, …).
    Guard,
    /// The other side is closed.
    Closed,
    /// Already done.
    Already,
    /// The body is too large.
    TooLarge,
    /// Recorded but waiting for delivery: the recipient waits for a permission, so a person must act. Only message
    /// delivery (`deliver::Delivery::Blocked`).
    Blocked,
    /// Out of resources (disk full).
    Full,
    /// A stop condition (concurrency, overlapping declares).
    Gate,
    /// An outside command failed.
    External,
    /// A lock cannot be taken.
    Lock,
    /// Not answerable: no message with that ID, not a question, final or declare info to the banto, or the answer
    /// cannot be read as an approval (no approval route, outside the delegation, a grant from the ui role).
    Unanswerable,
    /// Not done now; run the same command again later (no free VERIFY slot or someone ahead in the slot queue, a verify
    /// still running when the caller returns, `bnt wait` ran out with nothing). Nothing needs a person (unlike
    /// [`Code::Blocked`]).
    Later,
    /// `bnt land` stopped where the lead must decide (`Stopped: <why>`; the output has the options and the next step).
    Stopped,
    /// The exit status of a command that `bnt` ran, passed on as it is (`bnt slot`). Never one of the numbers above:
    /// [`Code::from_exit`] gives those their own variant.
    Passed(u8),
}

impl Code {
    const NAMED: [Code; 16] = [
        Code::Internal,
        Code::Usage,
        Code::Context,
        Code::Transition,
        Code::Guard,
        Code::Closed,
        Code::Already,
        Code::TooLarge,
        Code::Blocked,
        Code::Full,
        Code::Gate,
        Code::External,
        Code::Lock,
        Code::Unanswerable,
        Code::Later,
        Code::Stopped,
    ];

    /// The process exit status.
    pub const fn exit(self) -> u8 {
        match self {
            Code::Internal => 1,
            Code::Usage => 2,
            Code::Context => 3,
            Code::Transition => 4,
            Code::Guard => 5,
            Code::Closed => 6,
            Code::Already => 7,
            Code::TooLarge => 8,
            Code::Blocked => 10,
            Code::Full => 11,
            Code::Gate => 12,
            Code::External => 13,
            Code::Lock => 14,
            Code::Unanswerable => 15,
            Code::Later => 16,
            Code::Stopped => 17,
            Code::Passed(n) => n,
        }
    }

    /// The code of an exit status that comes from outside: a number that `bnt` uses itself reads as that code, so its
    /// reason word is the same as when `bnt` fails with it.
    pub fn from_exit(n: u8) -> Code {
        Code::NAMED
            .into_iter()
            .find(|c| c.exit() == n)
            .unwrap_or(Code::Passed(n))
    }

    /// [`Code::from_exit`] for a status wider than a byte (a child's exit code, 128 + a signal number): clamped to 0..=255.
    pub fn from_status(n: i32) -> Code {
        Code::from_exit(u8::try_from(n.clamp(0, 255)).unwrap_or(u8::MAX))
    }
}

impl From<Code> for u8 {
    fn from(c: Code) -> u8 {
        c.exit()
    }
}

/// The machine reason word of a failure or a delivery (`reason` of `--json`; the list for readers is
/// docs/reference/machine-codes.md).
///
/// In `post answer --json`, when posted is true the reason is the delivery result; when false, why nothing was posted.
/// Other `--json` failures take [`Fail::reason`].
///
/// | reason | exit | posted | notified | meaning |
/// |---|---|---|---|---|
/// | delivered | 0 | true | true | hc send accepted it |
/// | waiting | 0 | true | true | the recipient waits in `bnt wait` (wait returns and reads it) |
/// | busy | 0 | true | true | another delivery is sending to the same recipient (read with that signal) |
/// | already-read | 0 | true | true | read when the lock was taken, or after it was delivered |
/// | working | 0 | true | false | the recipient is working (the Stop hook passes it at the end of the turn) |
/// | draft | 0 | true | false | the recipient's input box has a draft (the Stop hook or the watcher passes it) |
/// | deferred | 0 | true | false | hc cannot be used or the delivery record failed (the Stop hook passes it) |
/// | blocked | 10 | true | false | the recipient waits for a permission; not sent |
/// | term-down | 6 | true | false | the recipient's terminal is down |
/// | no-term | 6 | true | false | the recipient's terminal is not in the ledger |
/// | job-held | 6 | false | false | the job is held; not posted |
/// | job-done | 6 | false | false | the job has ended; not posted |
/// | answered | 7 | false | false | another answer was already sent to that message |
/// | superseded | 7 | false | false | that message was withdrawn |
/// | message-done | 7 | false | false | that message is done without an answer |
/// | no-message | 15 | false | false | no message with that ID |
/// | not-answerable | 15 | false | false | not a question or final to the banto |
/// | needs-approval | 15 | false | false | an answer from ui to a message whose decisions need an approval (the banto answers with `--approve`) |
/// | answer-needs-approval | 15 | false | false | the banto's answer picked an option that says `--approve X`, and --approve has no X |
/// | no-approval-path | 15 | false | false | no approval route for `--approve` (no button answer, the `--said` words do not match) |
/// | outside-delegation | 15 | false | false | an answer by the delegation route outside the delegation |
/// | ui-grant | 15 | false | false | ui gave `--approve` or `--wait-ok` |
/// | ui-from-agent | 3 | false | false | ui called from below an agent in the ledger, or bnt cannot tell (every write of ui) |
/// | choice-mismatch | 5 | false | false | `--choice` does not fit the decision |
/// | wait-choice | 5 | false | false | the banto answered a final without `--wait-ok` or `--no-wait`, or gave both (any answer) |
/// | declare-needs-answer | 5 | — | — | a `bnt done` failure (not in the post answer JSON): a declare info has no answer (a held job's may be done without one) |
/// | usage, context, guard, too-large, full, lock, later, internal, error | 2, 3, 5, 8, 11, 14, 16, 1, other | false | false | none of the above (from the exit code) |
///
/// `perm answer --json` has its own words (`posted` is true for the first two): perm-delivered and perm-recorded (0),
/// perm-closed (7), no-perm and perm-unseen (15), perm-hash and perm-scope (5).
///
/// Also no-message of `show <message ID> --json` (exit 2) and no-ask, ask-open of `ask` (docs/reference/machine-codes.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Delivered,
    Waiting,
    Busy,
    AlreadyRead,
    Working,
    Draft,
    Deferred,
    Blocked,
    TermDown,
    NoTerm,
    JobHeld,
    JobDone,
    Answered,
    Superseded,
    MessageDone,
    NoMessage,
    NotAnswerable,
    NeedsApproval,
    ChoiceMismatch,
    AnswerNeedsApproval,
    DeclareNeedsAnswer,
    /// `ask answer --json`: no such ask (in place of no-message).
    NoAsk,
    /// `bnt ask --ref`: the same message already has an open ask with other content.
    AskOpen,
    /// `bnt sync`: merging the base in conflicted (exit 13; it was stopped and put back).
    SyncConflict,
    /// `bnt merge <task>`: merging the task into the integration branch conflicted (exit 13; it was aborted).
    MergeConflict,
    /// `bnt automerge enable`, `bnt sync`, `bnt merge --to-base`: a reader of the JSON version does not read the new
    /// version, so the merge waits (exit 16)
    Readers,
    /// The same commands: a question of the job waits for its answer, and no approval carries the merge (exit 5)
    OpenQuestion,
    /// `post answer --approve`: no approval route was found (no button answer naming the job, or the `--said` words are
    /// not the user's words or do not name the job). exit 15
    NoApprovalPath,
    /// `post answer --approve` by the delegation route: outside the delegation (the config or its checks). exit 15
    OutsideDelegation,
    /// `post answer` from the ui role with `--approve` or `--wait-ok` (only the banto gives them). exit 15
    UiGrant,
    /// Any write of the ui role: the call comes from below an agent the ledger knows, or the processes above it cannot be
    /// read. exit 3
    UiFromAgent,
    /// `post answer`: the banto answered a final with neither `--wait-ok` nor `--no-wait`, or both were given. exit 5
    WaitChoice,
    /// `post rework`: the limit of answers to questions and instructions before the report is reached. exit 5
    AnswerLimit,
    /// A job name or short name that matches no job (`reopen`, and every command that resolves a job). exit 2
    NoJob,
    /// `reopen`: the agent of the lead runs (its terminal is live and its SDK conversation has not ended). exit 4
    LeadAlive,
    /// `reopen`: hc does not answer, so bnt cannot tell whether the lead runs. exit 13
    LeadUnknown,
    /// `perm answer`: recorded, and the waiting hook gave the answer to the agent. exit 0
    PermDelivered,
    /// `perm answer`: recorded; the waiting hook has not taken it yet. exit 0
    PermRecorded,
    /// `perm answer`: the prompt does not wait any more (`perm.closed_why` says why). exit 7
    PermClosed,
    /// `perm answer`, `show p<N>`: no permission prompt with that ID. exit 15
    NoPerm,
    /// `perm answer`: `--hash` is not the hash of the prompt, so the answer is to something else. exit 5
    PermHash,
    /// `perm answer`: the prompt cannot be answered for that scope. exit 5
    PermScope,
    /// `perm answer --allow`: bnt cannot show the whole tool input, so the user cannot have read it (deny works). exit 15
    PermUnseen,
    // The words of failures that carry no reason, from the exit code (`Fail::reason`).
    Usage,
    Context,
    Guard,
    TooLarge,
    Full,
    Lock,
    Later,
    Internal,
    /// An exit code with no word of its own (read the exit).
    Error,
}

impl Reason {
    /// The word in the JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Delivered => "delivered",
            Reason::Waiting => "waiting",
            Reason::Busy => "busy",
            Reason::AlreadyRead => "already-read",
            Reason::Working => "working",
            Reason::Draft => "draft",
            Reason::Deferred => "deferred",
            Reason::Blocked => "blocked",
            Reason::TermDown => "term-down",
            Reason::NoTerm => "no-term",
            Reason::JobHeld => "job-held",
            Reason::JobDone => "job-done",
            Reason::Answered => "answered",
            Reason::Superseded => "superseded",
            Reason::MessageDone => "message-done",
            Reason::NoMessage => "no-message",
            Reason::NotAnswerable => "not-answerable",
            Reason::NeedsApproval => "needs-approval",
            Reason::ChoiceMismatch => "choice-mismatch",
            Reason::AnswerNeedsApproval => "answer-needs-approval",
            Reason::DeclareNeedsAnswer => "declare-needs-answer",
            Reason::NoAsk => "no-ask",
            Reason::AskOpen => "ask-open",
            Reason::SyncConflict => "sync-conflict",
            Reason::MergeConflict => "merge-conflict",
            Reason::Readers => "readers",
            Reason::OpenQuestion => "open-question",
            Reason::NoApprovalPath => "no-approval-path",
            Reason::OutsideDelegation => "outside-delegation",
            Reason::UiGrant => "ui-grant",
            Reason::UiFromAgent => "ui-from-agent",
            Reason::WaitChoice => "wait-choice",
            Reason::AnswerLimit => "answer-limit",
            Reason::NoJob => "no-job",
            Reason::LeadAlive => "lead-alive",
            Reason::LeadUnknown => "lead-unknown",
            Reason::PermDelivered => "perm-delivered",
            Reason::PermRecorded => "perm-recorded",
            Reason::PermClosed => "perm-closed",
            Reason::NoPerm => "no-perm",
            Reason::PermHash => "perm-hash",
            Reason::PermScope => "perm-scope",
            Reason::PermUnseen => "perm-unseen",
            Reason::Usage => "usage",
            Reason::Context => "context",
            Reason::Guard => "guard",
            Reason::TooLarge => "too-large",
            Reason::Full => "full",
            Reason::Lock => "lock",
            Reason::Later => "later",
            Reason::Internal => "internal",
            Reason::Error => "error",
        }
    }

    /// The word of a failure that carries no reason of its own.
    fn of_code(code: Code) -> Reason {
        match code {
            Code::Internal => Reason::Internal,
            Code::Usage => Reason::Usage,
            Code::Context => Reason::Context,
            Code::Guard => Reason::Guard,
            Code::TooLarge => Reason::TooLarge,
            Code::Full => Reason::Full,
            Code::Lock => Reason::Lock,
            Code::Later => Reason::Later,
            Code::Transition
            | Code::Closed
            | Code::Already
            | Code::Blocked
            | Code::Gate
            | Code::External
            | Code::Unanswerable
            | Code::Stopped
            | Code::Passed(_) => Reason::Error,
        }
    }
}

/// A failure. `msg` says why; `fix` is the one line that says how to fix it (always printed on stderr).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fail {
    pub code: Code,
    pub msg: String,
    pub fix: String,
    /// The machine reason word, when the failure has one of its own.
    pub reason: Option<Reason>,
}

pub type Res<T> = Result<T, Fail>;

impl Fail {
    pub fn new(code: Code, msg: impl Into<String>, fix: impl Into<String>) -> Self {
        Fail {
            code,
            msg: msg.into(),
            fix: fix.into(),
            reason: None,
        }
    }

    /// Adds the machine reason word.
    pub fn with_reason(mut self, reason: Reason) -> Self {
        self.reason = Some(reason);
        self
    }

    /// The reason word for `--json`: the one added with [`Fail::with_reason`], or else the word of the exit code.
    pub fn reason(&self) -> Reason {
        self.reason.unwrap_or(Reason::of_code(self.code))
    }

    pub fn usage(msg: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(Code::Usage, msg, fix)
    }

    pub fn context(msg: impl Into<String>, fix: impl Into<String>) -> Self {
        Self::new(Code::Context, msg, fix)
    }

    /// A failure whose content `bnt` cannot judge (I/O, SQLite, JSON, …). The fix is the shared one.
    fn unexpected(msg: impl Into<String>) -> Self {
        Self::new(Code::Internal, msg, common_fix())
    }

    /// The fix printed on stderr. An empty fix falls back to the shared one, so every failure prints a fix line.
    pub fn fix_line(&self) -> String {
        if self.fix.trim().is_empty() {
            common_fix()
        } else {
            self.fix.clone()
        }
    }

    pub fn internal(msg: impl Into<String>) -> Self {
        Self::new(
            Code::Internal,
            msg,
            format!("a bug in {BIN}. Send this output as is to the lead (or the banto)"),
        )
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (exit {})", self.msg, self.code.exit())
    }
}

/// The shared fix (failures that cannot be judged, empty fixes, panics). Look at the state before running again.
fn common_fix() -> String {
    format!(
        "check the state with {BIN} doctor. If it keeps failing, send this output as is to the lead (or the banto)"
    )
}

const FULL_FIX: &str = "nothing was written. Free up space, then run the same command again";

impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode;
        if let rusqlite::Error::SqliteFailure(ref f, _) = e {
            match f.code {
                ErrorCode::DiskFull => {
                    return Fail::new(
                        Code::Full,
                        format!("cannot write the ledger: {e}"),
                        FULL_FIX,
                    );
                }
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                    return Fail::new(
                        Code::Lock,
                        format!("cannot lock the ledger: {e}"),
                        format!(
                            "wait for the other {BIN} to finish, then run the same command again (check with {BIN} status)"
                        ),
                    );
                }
                _ => {}
            }
        }
        Fail::unexpected(format!("ledger operation failed: {e}"))
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::StorageFull {
            return Fail::new(Code::Full, format!("cannot write: {e}"), FULL_FIX);
        }
        Fail::unexpected(format!("I/O failed: {e}"))
    }
}

impl From<serde_json::Error> for Fail {
    fn from(e: serde_json::Error) -> Self {
        Fail::unexpected(format!("JSON processing failed: {e}"))
    }
}

/// The two stderr lines of a failure, headed by `bin` (`bnt-stats` prints the same form).
pub(crate) fn print_fail_as(bin: &str, f: &Fail) {
    eprintln!("{bin}: {}", f.msg);
    eprintln!("{}{}", names::FIX_MARK, f.fix_line());
}

/// After the default panic message (exit 101), also prints the shared fix line, outside the hooks too. Only for the
/// main thread: the caller turns a panic of another thread into a `Fail`.
pub(crate) fn install_panic_fix() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        if std::thread::current().name() == Some("main") {
            eprintln!("{}{}", names::FIX_MARK, common_fix());
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_fix_falls_back_to_the_shared_fix() {
        let shared = Fail::new(Code::Guard, "why", "").fix_line();
        assert!(!shared.trim().is_empty());
        assert_eq!(Fail::new(Code::Guard, "why", "  \n").fix_line(), shared);
        assert_eq!(Fail::usage("why", "do this").fix_line(), "do this");
    }

    #[test]
    fn io_errors_map_a_full_disk_to_exit_11_and_the_rest_to_exit_1() {
        let other = Fail::from(std::io::Error::other("broken"));
        assert_eq!(other.code.exit(), 1);
        assert_eq!(other.reason().as_str(), "internal");
        let full = Fail::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
        assert_eq!(full.code.exit(), 11);
        assert_eq!(full.reason().as_str(), "full");
    }

    #[test]
    fn the_reason_added_wins_over_the_word_of_the_exit_code() {
        let plain = Fail::new(Code::Unanswerable, "why", "fix");
        assert_eq!(plain.reason().as_str(), "error");
        let named = plain.with_reason(Reason::NoMessage);
        assert_eq!(named.reason().as_str(), "no-message");
        assert_eq!(Fail::usage("why", "fix").reason().as_str(), "usage");
    }
}
