//! The job state machine: the rules T1 to T14 and T4', and the one pure function [`next`] that decides every change of
//! `jobs.state` together with what goes with it (the epoch, `wait_ok`, `result` and `closed_at`).
//!
//! The commands read the state and the guards (unread messages, `wait_ok`, whether the lead's terminal is live) inside
//! their transaction, ask [`next`], and either write the [`Transition`] it returns with `message::transition_note` or word
//! the [`Refusal`] for the screen. No other place decides which state comes next.
//!
//! `wait_ok` is raised outside this machine: `bnt start --wait-ok` writes it with the row, and reading a request or
//! answer with `--wait-ok` sets it in any state, with or without a transition (`message::lead_read_effects`). Only T5
//! lowers it.
//!
//! The PR columns of a job (`pr_url`, `pr_head`) are not part of this machine.

use crate::error::Fail;
use crate::lifecycle::{CLOSE_RESULT, Outcome};
use crate::records::JobState;

crate::word::word_enum! {
    /// The rule of a transition. The word is the `rule` of the transition event in events (unchanged from the words
    /// that were written before this type).
    pub enum Rule {
        /// (no job) → starting: `bnt start`
        T1 => "T1",
        /// starting → active: the bound lead's first call
        T2 => "T2",
        /// active → awaiting_final: the lead posts a final
        T3 => "T3",
        /// awaiting_final → active: the lead reads the answer to its final
        T4 => "T4",
        /// awaiting_final → active: the lead reads a request (its final is withdrawn)
        T4Prime => "T4'",
        /// active → waiting: `bnt finish wait`
        T5 => "T5",
        /// waiting → active: the lead reads a request or an answer
        T6 => "T6",
        /// active | awaiting_final | waiting → closing: step (1) of `bnt finish done|hold`
        T7 => "T7",
        /// closing → done | held: step (3) of finish
        T8 => "T8",
        /// held → active: `bnt reopen`
        T9 => "T9",
        /// starting | active | awaiting_final | waiting → active: `bnt reopen` of a lead whose terminal went down
        T10 => "T10",
        /// closing → closing: `bnt reopen` while closing (the rest of finish is handed to the new lead)
        T11 => "T11",
        /// closing → active: the lead reads a request while closing
        T12 => "T12",
        /// held → done: `bnt close`
        T13 => "T13",
        /// awaiting_final → active: the lead withdraws its live final (`bnt withdraw`)
        T14 => "T14",
    }
}

impl Rule {
    /// Whether the transition adds one to `jobs.epoch`. T1 makes the row (epoch 0) and T11 stays closing, so neither
    /// counts; every other rule does.
    pub const fn moves_epoch(self) -> bool {
        match self {
            Rule::T1 | Rule::T11 => false,
            Rule::T2
            | Rule::T3
            | Rule::T4
            | Rule::T4Prime
            | Rule::T5
            | Rule::T6
            | Rule::T7
            | Rule::T8
            | Rule::T9
            | Rule::T10
            | Rule::T12
            | Rule::T13
            | Rule::T14 => true,
        }
    }
}

/// How a finish that closes ends (`bnt finish done|hold`, and `bnt close` ends as done). `finish wait` is not one: it
/// does not pass through closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Done,
    Hold,
}

impl End {
    /// The state after closing.
    pub const fn state(self) -> JobState {
        match self {
            End::Done => JobState::Done,
            End::Hold => JobState::Held,
        }
    }

    /// The route word (events note `route`, the screen).
    pub const fn label(self) -> &'static str {
        match self {
            End::Done => "done",
            End::Hold => "hold",
        }
    }
}

/// What the lead read, as far as the job state cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    /// a request
    Request,
    /// an answer to the lead's final
    AnswerToFinal,
    /// an answer to anything else (a question)
    Answer,
    /// any other kind (info, report, …)
    Other,
}

/// What happens to a job. The guards that a command reads from the ledger or hc come in as fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobEvent {
    /// `bnt start` makes the job (T1)
    Start,
    /// the bound lead's first `bnt` call (T2)
    FirstCall,
    /// `bnt post final` (T3). `unread`: the lead has unread messages
    PostFinal { unread: bool },
    /// the lead read a message (T4, T4', T6, T12)
    Read(Read),
    /// the lead withdraws its live final: the newest final of the job that is not done or withdrawn (T14)
    WithdrawFinal,
    /// `bnt finish wait` (T5)
    FinishWait { wait_ok: bool, unread: bool },
    /// step (1) of `bnt finish done|hold` (T7). `unfinished`: the finish would leave work that nobody ends
    /// ([`crate::flow::Unfinished`])
    FinishBegin { unread: bool, unfinished: bool },
    /// step (3) of finish (T8): the unread messages counted again
    FinishClose {
        end: End,
        result: Outcome,
        unread: bool,
    },
    /// `bnt reopen` (T9, T10, T11). `live`: whether the agent runs in the lead's terminal (a terminal with only the
    /// shell left is not live; None: hc did not answer)
    Reopen { live: Option<bool> },
    /// `bnt close` of a held job (T13), always with [`CLOSE_RESULT`]
    Close,
}

/// What a transition writes besides the state, the epoch and the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Columns {
    /// nothing else
    Keep,
    /// `wait_ok=0`: the permission is used up by this one wait (T5)
    UseUpWaitOk,
    /// `result` and `closed_at` are written (T8, T13)
    Close(Outcome),
    /// `closed_at=NULL` (T9, T10). `result` stays as it was: a reopened job keeps the result of its last close until
    /// it closes again
    Reopen,
}

/// A change that [`next`] allows. `from` is None only for T1 (the job row does not exist yet).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Transition {
    pub from: Option<JobState>,
    pub to: JobState,
    pub rule: Rule,
    pub columns: Columns,
}

/// Why [`next`] allows no transition. The command words it for the screen with the state it read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No rule leaves this state on this event (a command: exit 4; a read: nothing moves; T2: nothing to do)
    NoRule(JobState),
    /// The job is already where the event leads, or past it: finish wait while waiting, close of a done job (exit 7),
    /// finish while closing (it goes on), finish of a held or done job (nothing to do), post final while awaiting
    /// final (a rerun or exit 4)
    Already(JobState),
    /// The job is done and cannot come back (reopen: exit 6)
    Closed,
    /// The lead has unread messages (exit 5)
    Unread,
    /// The finish would leave work that nobody ends (exit 5)
    Unfinished,
    /// No permission to wait (exit 5)
    NoWaitOk,
    /// reopen: the lead's terminal is live (exit 4)
    Live,
    /// reopen: hc did not tell whether the lead's terminal is live (exit 13)
    LiveUnknown,
    /// An event other than [`JobEvent::Start`] for a job that does not exist, or a start of one that does
    NoJob,
}

impl Refusal {
    /// The failure for a refusal that the caller's event cannot get (a bug in `bnt`).
    pub fn bug(self) -> Fail {
        Fail::internal(format!("no job transition for this event: {self:?}"))
    }
}

fn to(from: JobState, to: JobState, rule: Rule) -> Transition {
    Transition {
        from: Some(from),
        to,
        rule,
        columns: Columns::Keep,
    }
}

/// The one decision of the job state: from `from` (None: no job yet) on `ev`, the transition to write or why there is
/// none. The order of the checks is the order the commands checked them in: the state first, then the guards.
pub fn next(from: Option<JobState>, ev: JobEvent) -> Result<Transition, Refusal> {
    use JobState::{Active, AwaitingFinal, Closing, Done, Held, Starting, Waiting};
    let s = match (from, ev) {
        (None, JobEvent::Start) => {
            return Ok(Transition {
                from: None,
                to: Starting,
                rule: Rule::T1,
                columns: Columns::Keep,
            });
        }
        (Some(_), JobEvent::Start) | (None, _) => return Err(Refusal::NoJob),
        (Some(s), _) => s,
    };
    match ev {
        JobEvent::Start => Err(Refusal::NoJob),
        JobEvent::FirstCall => match s {
            Starting => Ok(to(s, Active, Rule::T2)),
            Active | AwaitingFinal | Waiting | Closing | Held | Done => Err(Refusal::NoRule(s)),
        },
        JobEvent::PostFinal { unread } => match s {
            Active if unread => Err(Refusal::Unread),
            Active => Ok(to(s, AwaitingFinal, Rule::T3)),
            AwaitingFinal => Err(Refusal::Already(s)),
            Starting | Waiting | Closing | Held | Done => Err(Refusal::NoRule(s)),
        },
        JobEvent::Read(r) => match (r, s) {
            (Read::AnswerToFinal, AwaitingFinal) => Ok(to(s, Active, Rule::T4)),
            (Read::Request, AwaitingFinal) => Ok(to(s, Active, Rule::T4Prime)),
            (Read::Request | Read::AnswerToFinal | Read::Answer, Waiting) => {
                Ok(to(s, Active, Rule::T6))
            }
            (Read::Request, Closing) => Ok(to(s, Active, Rule::T12)),
            (Read::Answer | Read::Other, AwaitingFinal)
            | (Read::Other, Waiting)
            | (Read::AnswerToFinal | Read::Answer | Read::Other, Closing)
            | (_, Starting | Active | Held | Done) => Err(Refusal::NoRule(s)),
        },
        JobEvent::WithdrawFinal => match s {
            AwaitingFinal => Ok(to(s, Active, Rule::T14)),
            Starting | Active | Waiting | Closing | Held | Done => Err(Refusal::NoRule(s)),
        },
        JobEvent::FinishWait { wait_ok, unread } => match s {
            Active if !wait_ok => Err(Refusal::NoWaitOk),
            Active if unread => Err(Refusal::Unread),
            Active => Ok(Transition {
                columns: Columns::UseUpWaitOk,
                ..to(s, Waiting, Rule::T5)
            }),
            Waiting => Err(Refusal::Already(s)),
            Starting | AwaitingFinal | Closing | Held | Done => Err(Refusal::NoRule(s)),
        },
        JobEvent::FinishBegin { unread, unfinished } => match s {
            Active | AwaitingFinal | Waiting if unread => Err(Refusal::Unread),
            // closing too: the finish run again may have another result
            Active | AwaitingFinal | Waiting | Closing if unfinished => Err(Refusal::Unfinished),
            Active | AwaitingFinal | Waiting => Ok(to(s, Closing, Rule::T7)),
            Closing | Held | Done => Err(Refusal::Already(s)),
            Starting => Err(Refusal::NoRule(s)),
        },
        JobEvent::FinishClose {
            end,
            result,
            unread,
        } => match s {
            Closing if unread => Err(Refusal::Unread),
            Closing => Ok(Transition {
                columns: Columns::Close(result),
                ..to(s, end.state(), Rule::T8)
            }),
            Starting | Active | AwaitingFinal | Waiting | Held | Done => Err(Refusal::NoRule(s)),
        },
        JobEvent::Reopen { live } => match (s, live) {
            (Done, _) => Err(Refusal::Closed),
            (_, Some(true)) => Err(Refusal::Live),
            (_, None) => Err(Refusal::LiveUnknown),
            (Held, Some(false)) => Ok(Transition {
                columns: Columns::Reopen,
                ..to(s, Active, Rule::T9)
            }),
            (Starting | Active | AwaitingFinal | Waiting, Some(false)) => Ok(Transition {
                columns: Columns::Reopen,
                ..to(s, Active, Rule::T10)
            }),
            (Closing, Some(false)) => Ok(to(s, Closing, Rule::T11)),
        },
        JobEvent::Close => match s {
            Held => Ok(Transition {
                columns: Columns::Close(CLOSE_RESULT),
                ..to(s, Done, Rule::T13)
            }),
            Done => Err(Refusal::Already(s)),
            Starting | Active | AwaitingFinal | Waiting | Closing => Err(Refusal::NoRule(s)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The short form of one result: `<to>/<rule>[/<columns>]` or `!<refusal>`.
    fn short(r: Result<Transition, Refusal>) -> String {
        match r {
            Ok(t) => {
                let c = match t.columns {
                    Columns::Keep => String::new(),
                    Columns::UseUpWaitOk => "/use-up".into(),
                    Columns::Close(o) => format!("/close {}", o.word()),
                    Columns::Reopen => "/reopen".into(),
                };
                format!("{}/{}{c}", t.to, t.rule)
            }
            Err(Refusal::NoRule(_)) => "!no".into(),
            Err(Refusal::Already(_)) => "!already".into(),
            Err(Refusal::Closed) => "!closed".into(),
            Err(Refusal::Unread) => "!unread".into(),
            Err(Refusal::Unfinished) => "!unfinished".into(),
            Err(Refusal::NoWaitOk) => "!no-wait-ok".into(),
            Err(Refusal::Live) => "!live".into(),
            Err(Refusal::LiveUnknown) => "!live?".into(),
            Err(Refusal::NoJob) => "!no-job".into(),
        }
    }

    /// Every event (with each value of its guards) from no job and from every state, against a table written by hand.
    #[test]
    fn every_state_and_event_gives_its_transition() {
        use JobEvent as E;
        let starts = [
            None,
            Some(JobState::Starting),
            Some(JobState::Active),
            Some(JobState::AwaitingFinal),
            Some(JobState::Waiting),
            Some(JobState::Closing),
            Some(JobState::Held),
            Some(JobState::Done),
        ];
        let ok = Outcome::Success;
        #[rustfmt::skip]
        let table: &[(JobEvent, [&str; 8])] = &[
            //                                                     none                starting            active              awaiting_final      waiting             closing                     held                         done
            (E::Start,                                             ["starting/T1",     "!no-job",          "!no-job",          "!no-job",          "!no-job",          "!no-job",                  "!no-job",                   "!no-job"]),
            (E::FirstCall,                                         ["!no-job",         "active/T2",        "!no",              "!no",              "!no",              "!no",                      "!no",                       "!no"]),
            (E::PostFinal { unread: false },                       ["!no-job",         "!no",              "awaiting_final/T3","!already",         "!no",              "!no",                      "!no",                       "!no"]),
            (E::PostFinal { unread: true },                        ["!no-job",         "!no",              "!unread",          "!already",         "!no",              "!no",                      "!no",                       "!no"]),
            (E::Read(Read::Request),                               ["!no-job",         "!no",              "!no",              "active/T4'",       "active/T6",        "active/T12",               "!no",                       "!no"]),
            (E::Read(Read::AnswerToFinal),                         ["!no-job",         "!no",              "!no",              "active/T4",        "active/T6",        "!no",                      "!no",                       "!no"]),
            (E::Read(Read::Answer),                                ["!no-job",         "!no",              "!no",              "!no",              "active/T6",        "!no",                      "!no",                       "!no"]),
            (E::Read(Read::Other),                                 ["!no-job",         "!no",              "!no",              "!no",              "!no",              "!no",                      "!no",                       "!no"]),
            (E::WithdrawFinal,                                     ["!no-job",         "!no",              "!no",              "active/T14",       "!no",              "!no",                      "!no",                       "!no"]),
            (E::FinishWait { wait_ok: true, unread: false },       ["!no-job",         "!no",              "waiting/T5/use-up","!no",              "!already",         "!no",                      "!no",                       "!no"]),
            (E::FinishWait { wait_ok: true, unread: true },        ["!no-job",         "!no",              "!unread",          "!no",              "!already",         "!no",                      "!no",                       "!no"]),
            (E::FinishWait { wait_ok: false, unread: false },      ["!no-job",         "!no",              "!no-wait-ok",      "!no",              "!already",         "!no",                      "!no",                       "!no"]),
            (E::FinishWait { wait_ok: false, unread: true },       ["!no-job",         "!no",              "!no-wait-ok",      "!no",              "!already",         "!no",                      "!no",                       "!no"]),
            (E::FinishBegin { unread: false, unfinished: false },  ["!no-job",         "!no",              "closing/T7",       "closing/T7",       "closing/T7",       "!already",                 "!already",                  "!already"]),
            (E::FinishBegin { unread: true, unfinished: false },   ["!no-job",         "!no",              "!unread",          "!unread",          "!unread",          "!already",                 "!already",                  "!already"]),
            (E::FinishBegin { unread: false, unfinished: true },   ["!no-job",         "!no",              "!unfinished",      "!unfinished",      "!unfinished",      "!unfinished",              "!already",                  "!already"]),
            (E::FinishBegin { unread: true, unfinished: true },    ["!no-job",         "!no",              "!unread",          "!unread",          "!unread",          "!unfinished",              "!already",                  "!already"]),
            (E::FinishClose { end: End::Done, result: ok, unread: false }, ["!no-job", "!no",              "!no",              "!no",              "!no",              "done/T8/close success",    "!no",                       "!no"]),
            (E::FinishClose { end: End::Hold, result: ok, unread: false }, ["!no-job", "!no",              "!no",              "!no",              "!no",              "held/T8/close success",    "!no",                       "!no"]),
            (E::FinishClose { end: End::Done, result: ok, unread: true },  ["!no-job", "!no",              "!no",              "!no",              "!no",              "!unread",                  "!no",                       "!no"]),
            (E::FinishClose { end: End::Hold, result: ok, unread: true },  ["!no-job", "!no",              "!no",              "!no",              "!no",              "!unread",                  "!no",                       "!no"]),
            (E::Reopen { live: Some(false) },                      ["!no-job",         "active/T10/reopen","active/T10/reopen","active/T10/reopen","active/T10/reopen","closing/T11",              "active/T9/reopen",          "!closed"]),
            (E::Reopen { live: Some(true) },                       ["!no-job",         "!live",            "!live",            "!live",            "!live",            "!live",                    "!live",                     "!closed"]),
            (E::Reopen { live: None },                             ["!no-job",         "!live?",           "!live?",           "!live?",           "!live?",           "!live?",                   "!live?",                    "!closed"]),
            (E::Close,                                             ["!no-job",         "!no",              "!no",              "!no",              "!no",              "!no",                      "done/T13/close abort",      "!already"]),
        ];
        let mut wrong = Vec::new();
        for (ev, row) in table {
            for (from, want) in starts.iter().zip(row) {
                let got = short(next(*from, *ev));
                if got != *want {
                    wrong.push(format!("{from:?} × {ev:?}: want {want}, got {got}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
