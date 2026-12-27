//! The entry of the subcommands. The first line of stdout is the result and the last is `Next: …`; on a nonzero exit,
//! stderr has one `Fix:` line.

use crate::askall::Asks;
use crate::config::{self, Config};
use crate::context;
use crate::deliver;
use crate::env::Env;
use crate::error::{Fail, Res, install_panic_fix, print_fail_as};
use crate::flowcmd;
use crate::hook;
use crate::message;
use crate::names::{self, BIN};

mod branchrule;
mod dev;
mod doctor;
mod finish;
mod inbox;
mod land;
mod misc;
mod perm;
mod post;
mod selfinstall;
mod show;
mod start;
mod task;

use branchrule::cmd_branch_rule;
use dev::cmd_dev;
use doctor::cmd_doctor;
use finish::cmd_finish;
use inbox::{cmd_done, cmd_inbox, cmd_withdraw};
use land::cmd_land;
use misc::{cmd_version, cmd_whoami};
use perm::cmd_perm;
use post::cmd_post;
use show::{cmd_banto, cmd_show, cmd_status};
use start::{cmd_close, cmd_reopen, cmd_start};
use task::{cmd_declare, cmd_note, cmd_task};

fn help() -> String {
    format!(
        "\
{BIN}: the ledger and CLI for running coding agents. Supported agents: Claude Code

Usage:
  {BIN} <command>

Commands:
  version [--json]                    show the version (with the short git hash)
  whoami                              this terminal's role and job
  next [--full]                       the next step (from the caller's role and the ledger. --full also shows the standard lines: default, always-ask, details)
  post question|info|final            lead → banto (body on stdin; question --why hand|start|banto)
  post info --wake                    urgent info (a plain info does not wake the banto; it is bundled into one line in the next inbox)
  post info --declare|--decided       a declaration info (wakes the banto) / a decided info (--defer to read later). The mark goes in the ledger; the first line is the title
  post answer <ID> [--choice 1=2,…] [--approve {ap}[,…] [--via text --said '<words>'|delegated]] [--wait-ok|--no-wait] [--json]
                                      banto → lead. The {role}={ui} screen may only post an answer without --approve and --wait-ok, ask answer, perm answer, pause, resume, go off, reopen a lost lead
                                      and backlog keep, drop, hold and unhold
                                      An answer to a final needs --wait-ok (the lead may wait once) or --no-wait (it may not); without one, or with both, exit 5 (reason wait-choice. The screen needs neither)
                                      bnt decides the approval route by checking the ledger (you need not write --via). button: after the message was
                                      posted, the banto's session got a button answer, and the question text or the answer names the job
                                      (#PR number, job name, theme, short, q<queueID>). text: --said is the part of the user's later message
                                      that names the job. If none fits, exit 15 (reason no-approval-path; ask with a button).
                                      delegated: only when the approval is within a [[delegate]] range in the config (repo, approve, until, jobs),
                                      needs a decision, the integration diff does not touch the approval core, and it is not after a conflict
                                      (a re-ask message passes). Otherwise exit 15 (reason outside-delegation).
                                      Not readable as an approval is always exit 15 with a reason word: no-approval-path, outside-delegation,
                                      ui-grant ({role}={ui} gave --approve or --wait-ok), needs-approval, answer-needs-approval
  ask --ref <ID> [--json]             put a question in the ledger and end the turn (banto. Only for the Agent SDK banto with [ask] channel = ledger;
                                      otherwise exit 5 and point to AskUserQuestion. Built from the message's decisions, with the job name and
                                      #PR at the head of the question. --job <job> --question Q --option L[=description] … [--recommend N] is a question with no decision)
  ask answer a<N> [--choice 1=2,…] [--json]
                                      the screen ({role}={ui}) answers a question (text on stdin. One answer only; a different answer is exit 7)
  ask withdraw a<N> [--reason R]|list [--all] [--json]
                                      withdraw an open question (banto) / list questions (show a<N> [--json] for one). bnt withdraws a question
                                      whose source message is closed, and the open questions of a non-SDK banto when one registers
  perm answer p<N> --hash <hash> --allow|--deny [--scope once] [--from local|tailnet[:<login>]] [--json]
                                      the screen ({role}={ui}) answers a permission prompt of an agent (deny reason on stdin, optional. The hash is
                                      the one shown with the prompt. One answer only. Not an approval: --approve is only in post answer)
  perm list [--all] [--since <ms>] [--json]
                                      the permission prompts that wait now, newest first (--all: every one; --since: that appeared from then on.
                                      show p<N> [--json] for one, with the whole tool input while it waits)
  post request <job> [--wait-ok] [--external-file <path>]
                                      banto → lead (body on stdin)
  post stop <job>                     banto → lead (body on stdin)
  start --project <p> [--kind repo|machine|scratch|external] [--model m] [--base B] [--branch <name>]
        [--wait-ok] [--paths a,b] [--shared c,d] [--mcp] [--web] [--artifact] [--rollback '<how to roll back>'] [--force]
        [--external-file <path>] [<repo>] <short> <theme>
                                      start a lead (banto. Job text on stdin. --mcp allows MCP. --web allows WebFetch and the like. --artifact
                                      allows Artifact and Claude Docs for the lead (a job that builds something). machine and external need
                                      --rollback (exit 2 without it), and a running job of a different repo is let through. With a load gate
                                      set (none by default), a load average at or over it is exit 12; too little free worktree space is exit 11. --force goes past them (recorded in events))
                                      {rules}
  start --from-queue <ID> [--force]   start a queued job (banto)
                                      --external-file <path> (start, queue add, post request): text the user pasted
                                      (an issue, a log, someone else's message). bnt wraps it as external text
                                      (from: user-paste) and appends it after the body; the body itself is not wrapped
  queue add [--reason R] [--closes B1,B2] [--external-file <path>] <start args…>|list [--all] [--json]|next [--force]|cancel <ID> --reason R
        |hold <ID> [--reason R]|unhold <ID>
                                      queue a job to start later, list, take the free head, mark as put off (banto. Job text on stdin.
                                      --closes ties it to open backlog items; when the started job ends with success they are closed)
  backlog add [--check --when <job name>] [--reason R] <title>|list [--all] [--json]|keep <B>|drop <B> --why W|close <B> --why W
        |checked <B> <job>[,…]|hold <B> --reason 'after:<job|q<ID>>[,…] until:<YYYY-MM-DD[THH:MM]> text'|unhold <B>
                                      notes of next candidates and things to check later (add: banto and lead. Job text on stdin, optional.
                                      --check needs --when. keep, drop, close and checked: banto. Doing it again on a closed or dropped item is exit 7.
                                      checked: you read these maybe-done jobs and the item stays open; their marks go away.
                                      hold, unhold: banto and lead; after: and/or until:; when the wait is over the banto is woken once)
  reopen <job> [--json]               wake a failed or held lead again (banto. With stdin, it is posted as a request). The {role}={ui} screen may
                                      restart only the lead of an open job (not held, not done) whose agent does not run (a lost SDK
                                      conversation, a gone terminal, only the shell left); stdin is not read. It resumes the saved session
                                      when it can. Refusals: no-job (2), lead-alive (4), job-held / job-done (6), lead-unknown (13)
  close <job> --result abort --reason R
                                      close a held job without waking the lead (banto. The same ending as finish done --result abort.
                                      The reason is kept in events. Refused unless the job is held (use post stop for a running one).
                                      For stray terminals, cleanup --stray)
  pause [--reason R]                  pause new starts (refuses only start, with exit 12. Running jobs go on. banto, ui)
  resume                              lift the pause (banto, ui)
  go off [--job <job>] [--reason R]   ask the user about every item of the always-ask list again, whatever the config removes, for all jobs or one,
                                      and turn off the auto-merges that no approval of the user covers (banto, ui, a lead for its own job)
  go on [--job <job>] --said '<words>'
                                      end it (banto. --said is a copy of words the user typed after the off, and names the job with --job;
                                      otherwise exit 15)
  go                                  show whether everything is asked about, for which jobs and since when
  digest                              the last digest again, whole, with the same numbers (read-only): what was merged and chosen without
                                      asking the user. The banto gets one with the user's first message of a day
  finish done|hold|wait [--result success|failure|abort]
                                      close the job or go to standby (lead. The body for the banto is on stdin.
                                      Standby only once, after a start, request or answer with --wait-ok)
  task [<task> [--verify V] [--wave N] [--setup S] [--review yes|no] [--allow A]]
                                      show or write the task table (lead)
  note <text>                         write a one-line note on the job (lead)
  declare [--paths a,b] [--shared c,d] [--replace] [--repo R] [--base B]
                                      declare the paths you touch (lead. Adds to the current declaration: items you leave out stay, and
                                      paths and shared are appended. --replace replaces with only the items you give (paths and shared you
                                      leave out become empty). An overlap (paths, shared) between kind repo jobs is
                                      reported and let through. An overlap involving a kind other than repo is exit 12.
                                      If you widen the scope, bnt posts the declaration info to the banto (do not post it yourself))
  worker <task> [--force] [--external-file <path>]
                                      read the brief briefs/<task>.md, make a worktree and launch a worker (lead.
                                      The load and free-space gates are the same as start. --external-file: someone else's text
                                      copied into the brief's NOTES; given wrapped right after the brief, the brief file stays)
  reviewer <task> [--again]           launch the reviewer of a task with REVIEW: yes (lead. --again relaunches a stopped reviewer)
  mcp check                           for an --mcp job, check from the conversation record whether the MCP tools work in the lead's session (lead.
                                      If not, it posts a question to the banto, and worker and reviewer refuse until an answer comes)
  ask-delete <path>… --why '<reason>' ask the user to delete what permissions cannot delete (lead, worker. bnt deletes nothing. It builds a question
                                      to the banto with an `rm -rf -- '<path>'` block and the size. The answer reaches the lead)
  report [--file <path>]              post a report to the lead (worker, reviewer. Default reports/<task>.md, <task>.reviewer.md)
  report --verify-log <log>           write the exit code and tail of a bnt slot log into the report's ## VERIFY and post it (worker)
  post rework <task> [--file <path>] [--external-file <path>]
                                      send work back to the worker (lead. Up to 2 times. Body on stdin or --file.
                                      --external-file: someone else's text, wrapped and appended after the body)
  post rework <task> --from-pr        write the PR's failed checks and unresolved review threads to reports/<task>.pr-feedback.json and send back with that path
  verify [<task>|--integration] [--timeout <sec>] [--again]
                                      run VERIFY in the worktree (lead, worker. Returns once after 100 seconds)
  wait [--message] [--pr] [--worker <task>] [--verify <task>|--integration] [--timeout <sec>]
                                      wait for messages, the worker's state, the end of a verify, or a PR change (--pr. After auto-merge)
                                      (default 100 seconds. To wait in the background, use run_in_background with --timeout 1800 once.
                                      A lead's background wait does not return while nothing comes; on return it carries the message body and
                                      the next phase and step). A verify that was not run for lack of a slot joins the VERIFY slot queue and
                                      returns when its reservation is made
                                      (the reservation is 120 seconds by default; during it only that verify or sync may use the slot. For a lead's
                                      bnt verify step, wait runs it with the same arguments and waits until it ends)
  slot [--timeout <sec>] -- <command…>  take one VERIFY slot, run the command and return its exit code (anyone.
                                      Waits its turn in the queue; exit 16 if the turn does not come. A seat is held for 60 seconds, and
                                      running again waits from the same place. The worker runs VERIFY with this)
  merge <task>|--to-base              merge a verified task into the integration worktree. --to-base, for a repo with no remote,
                                      merges the integration branch into base with --no-ff after the merge approval (lead)
  cleanup [<task>…|--merged|--discard [<task>…]]
                                      clean up merged worktrees, branches and worker terminals (lead)
  cleanup --stray                     stop and remove only the worker and reviewer terminals left behind by a finished or held job (banto)
  cleanup --sweep-done                remove only the build output (sweep_dirs) of the workplaces of finished or held jobs, and print the size
                                      (banto. Worktrees, the ledger and reports stay. Free-space details are in doctor)
  pr create --title T --file F        push the integration branch and create a PR (lead)
  automerge enable [--method merge|squash|rebase]|disable
                                      turn on auto-merge for the PR at the approved head, or turn it off (lead)
  sync                                merge origin/<base> into the integration branch, rerun VERIFY and push (lead)
  land [--title T] [--file F] [--timeout <sec>]
                                      run the lead's fixed steps in one command: verify, reviewer, merge, cleanup, verify --integration, sync,
                                      pr create, then the final draft (exit 0); after the merge approval automerge enable, the serial PR wait and
                                      merge, sync of a behind PR, then exit 0 after the merge or Stopped: hold (hand over with finish hold). Where you
                                      decide: Stopped: <why>, options, next step (exit 17). Background: --timeout 1800 once (else 100 s, then exit 16)
  inbox [--full]                      read your unread messages (--full also shows the standard lines: counts and the always-ask note)
  done <ID>…                          mark messages as processed (an info whose first line is a declaration goes after its answer)
  done --digest                       mark the info bundled in the inbox as processed (banto)
  withdraw <ID> [--reason R]          withdraw a message that is not closed (a lead: messages it sent in its own job.
                                      The banto: messages it sent and unread messages to workers and reviewers. Already withdrawn is a no-op.
                                      An answer that approves can be withdrawn even when closed. A withdrawn merge approval turns off the
                                      job's auto-merge)
  show [<job>|<message ID>] [--full] [--all] [--page N] [--json] [--no-hc]
                                      one item in detail (a job shows a summary by default: state, tasks, messages that are not done. --full also shows
                                      declarations, terminals, all messages and events; --all shows all events. --json is read-only JSON. Message shows
                                      the whole body. For terminals, hc shows a finished terminal as gone. --no-hc does not call hc and shows the ledger as is)
  show <message ID> --answer-line <decision>=<option>,… [--json]
                                      build the post answer line from the options chosen for a question or final (--approve is the option's
                                      --approve X, or the approval it needs, of the decision where the recommendation was chosen. No --via. The body is not built.
                                      For a final the line ends with <--wait-ok|--no-wait>; replace it with one of them (as is, it does not run).
                                      Put printf '%s' '<answer text>' | in front and run it. --json is JSON with one key, line)
  status [--brief] [--json [--follow] [--all [--done-since <ms>]] [--with-body]] [--no-hc]
                                      the overall state (--all also shows finished jobs, up to {done}. --done-since shows jobs
                                      closed at or after the epoch ms without cutting by count. --with-body puts the body in open_messages. --no-hc does not call hc).
                                      Also shows VERIFY slot use and the queue (order, remaining reservation. --json has verify_queue).
                                      Before reading, it marks conversations whose Agent SDK host died as lost (--json has convs).
                                      --json --follow stays open and prints the whole JSON as one line now and each time it changes, with
                                      a heartbeat line in between (the key {stream} tells the lines apart; start it again when it ends)
  events [--since <seq>] --json
                                      events as JSON Lines in seq order (the UI's cursor)
  banto register [--take-over]        record this terminal as the banto in the ledger (exit 7 if another banto is alive. --take-over only to take over)
  banto start                         start the terminal banto here: runs Claude Code in auto mode in the banto's folder with
                                      CLAUDE_CODE_SILENT_TURN_REMINDER=0 for that claude only; its agent then runs banto register
  banto start --sdk [--take-over]     launch the banto in an Agent SDK host (talk on the UI screen. Exit 7 if a banto is alive.
                                      --take-over takes over the registration without stopping the previous agent. The hook tells the previous banto once)
  banto handoff --file <path>         check and store a handoff note (headings: story so far, on hold, user's preferences) (banto.
                                      The Stop hook asks for it when context passes the [limits] banto_context_k threshold)
  banto home                          create or refresh the banto's home folder (<root>/banto/home: the agent's instructions file and a copy
                                      of the guide. bnt self install runs it; banto start starts there by default. Hand additions go to
                                      the agent's local file, CLAUDE.local.md for Claude Code)
  sdk claim <terminal> --epoch N --pid <pid> --cc-version <version>
                                      the Agent SDK host takes the conversation (a different epoch is exit 7, and the host stops the agent and ends)
  sdk state <terminal> idle|working|blocked|lost [--pending n] [--why <word>]
                                      the host writes the conversation's state (convs and the terminal's state)
  sdk closed <terminal>               record that the host closed the conversation (the host runs it. People do not)
  sdk close <terminal>                close an Agent SDK host, check that the agent ended and remove the terminal (finish runs it;
                                      lead: run it again when finish left the terminal)
  branch-rule <repo>                  the branch naming rule of a repository, read-only (anyone): Rule-source: <file>:<line>
                                      and Rule: <line> for each line of its docs that names a branch rule (or Rule: none),
                                      Pattern: [not] <operator> <pattern> from its GitHub rulesets (or none, or unknown (<reason>)),
                                      then Default: the name start gives without --branch
  doctor                              check yourself, the ledger, hc and the personal config
  self install (--approved <ID> --job <job>|--first-install) [--force]
                                      install this {BIN} (a release put in a throwaway folder by the installer) into $HOME: smoke test,
                                      ledger copy and approval checks, then the switch (bnt self install --help)
  hook session-start|stop|watch|pre-tool
                                      called from the agent's hooks (people do not run it. pre-tool denies the forbidden operations of workers and reviewers,
                                      a git checkout that writes a file back (fix: git show <rev>:./<path> > <path>),
                                      a lead's {BIN} wait … & (fix: run_in_background), and a merge into main or a
                                      publish that does not go through {BIN}; for the banto it asks on the latter)
  help [<phase>|ask-rules [--json]|config [--json]]
                                      this text, the short steps of each phase, the always-ask IDs and the current list, the personal config template
                                      (config --json: the config file and the user language user_lang with its source)

Phases ({BIN} help <phase>):
{phases}"
,
        phases = crate::guide::phases_list(),
        done = crate::jsonout::DONE_LIMIT,
        role = names::env_var("ROLE"),
        ui = context::UI,
        ap = message::APPROVE_USAGE,
        stream = crate::follow::STREAM_KEY,
        rules = crate::startargs::start_args_rules(),
    )
}

fn print_fail(f: &Fail) {
    print_fail_as(BIN, f);
}

/// A subcommand of `bnt`: the first argument, read once in [`main`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Help,
    Version,
    Whoami,
    Next,
    Queue,
    Backlog,
    Ask,
    Perm,
    Events,
    Post,
    Inbox,
    Done,
    Withdraw,
    Show,
    Status,
    Banto,
    Start,
    Reopen,
    Close,
    Pause,
    Resume,
    Go,
    Digest,
    Finish,
    Task,
    Note,
    Declare,
    AskDelete,
    Sdk,
    Worker,
    Reviewer,
    Report,
    Verify,
    Wait,
    VerifyRun,
    Slot,
    Mcp,
    Merge,
    Cleanup,
    Pr,
    Automerge,
    Sync,
    Land,
    BranchRule,
    Doctor,
    Dev,
}

/// What the first argument asks for: a hook (its own rules for exit codes and panics) or a subcommand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Hook,
    /// `bnt self install`: it never opens the real ledger, so it does not end through [`finish`]
    SelfInstall,
    Run(Cmd),
}

/// The words of each subcommand (some have more than one). `hook` is not one: see [`Entry`].
const CMD_WORDS: &[(&str, Cmd)] = &[
    ("help", Cmd::Help),
    ("-h", Cmd::Help),
    ("--help", Cmd::Help),
    ("version", Cmd::Version),
    ("-V", Cmd::Version),
    ("--version", Cmd::Version),
    ("whoami", Cmd::Whoami),
    ("next", Cmd::Next),
    ("queue", Cmd::Queue),
    (names::BACKLOG_CMD, Cmd::Backlog),
    (names::ASK_CMD, Cmd::Ask),
    (names::PERM_CMD, Cmd::Perm),
    ("events", Cmd::Events),
    ("post", Cmd::Post),
    ("inbox", Cmd::Inbox),
    ("done", Cmd::Done),
    ("withdraw", Cmd::Withdraw),
    ("show", Cmd::Show),
    ("status", Cmd::Status),
    ("banto", Cmd::Banto),
    ("start", Cmd::Start),
    ("reopen", Cmd::Reopen),
    (names::CLOSE_CMD, Cmd::Close),
    ("pause", Cmd::Pause),
    ("resume", Cmd::Resume),
    ("go", Cmd::Go),
    ("digest", Cmd::Digest),
    ("finish", Cmd::Finish),
    ("task", Cmd::Task),
    ("note", Cmd::Note),
    ("declare", Cmd::Declare),
    (names::ASK_DELETE_CMD, Cmd::AskDelete),
    (names::SDK_CMD, Cmd::Sdk),
    ("worker", Cmd::Worker),
    ("reviewer", Cmd::Reviewer),
    ("report", Cmd::Report),
    ("verify", Cmd::Verify),
    ("wait", Cmd::Wait),
    ("__verify-run", Cmd::VerifyRun),
    ("slot", Cmd::Slot),
    (names::MCP_CMD, Cmd::Mcp),
    ("merge", Cmd::Merge),
    ("cleanup", Cmd::Cleanup),
    ("pr", Cmd::Pr),
    ("automerge", Cmd::Automerge),
    ("sync", Cmd::Sync),
    (names::LAND_CMD, Cmd::Land),
    (names::BRANCH_RULE_CMD, Cmd::BranchRule),
    ("doctor", Cmd::Doctor),
    ("dev", Cmd::Dev),
];

impl Entry {
    fn parse(word: &str) -> Option<Entry> {
        if word == "hook" {
            return Some(Entry::Hook);
        }
        if word == selfinstall::WORD {
            return Some(Entry::SelfInstall);
        }
        CMD_WORDS
            .iter()
            .find(|(w, _)| *w == word)
            .map(|(_, c)| Entry::Run(*c))
    }

    /// Whether the command handles a closed stdout itself, so SIGPIPE stays ignored: a hook keeps its exit code
    /// (0, or 2 to wake), `wait` and `land` report the reason they could not write with exit 13, `slot` returns the exit code
    /// of its child, and `status --follow` stops its `hc events` before it ends.
    fn keeps_sigpipe_ignored(self, rest: &[String]) -> bool {
        match self {
            Entry::Hook | Entry::Run(Cmd::Wait | Cmd::Slot | Cmd::Land) => true,
            Entry::Run(Cmd::Status) => rest
                .iter()
                .any(|a| a.strip_prefix("--") == Some(names::FOLLOW_FLAG)),
            Entry::SelfInstall | Entry::Run(_) => false,
        }
    }
}

impl Cmd {
    /// Whether the command prints its own failure JSON (`ask` with a question and `ask answer`; `ask list` and
    /// `ask withdraw` leave it to [`crate::jsonout::print_fail`]).
    fn prints_own_fail_json(self, rest: &[String]) -> bool {
        self == Cmd::Ask && !matches!(rest.first().map(String::as_str), Some("list" | "withdraw"))
    }
}

/// The entry of `bnt`. Returns the exit code.
pub fn main(args: &[String], env: &Env) -> u8 {
    let (word, rest) = match args.split_first() {
        Some((w, rest)) => (Some(w.as_str()), rest),
        None => (None, args),
    };
    // None: no argument (print the help); Some(Err): a word that is no command
    let entry = word.map(|w| Entry::parse(w).ok_or(w));
    if !matches!(entry, Some(Ok(e)) if e.keeps_sigpipe_ignored(rest)) {
        // Rust ignores SIGPIPE, so println! panics on a closed stdout (`bnt show | head -1`). Restore the default so
        // the process ends quietly instead.
        // SAFETY: first thing in main, before any thread; it only restores the default (no handler).
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
    let cmd = match entry {
        None => None,
        Some(Ok(Entry::Run(c))) => Some(c),
        Some(Ok(Entry::Hook)) => return hook_entry(rest, env),
        Some(Ok(Entry::SelfInstall)) => return selfinstall::main(rest, env),
        Some(Err(w)) => {
            install_panic_fix();
            return finish(Err(unknown_command(w)), None, rest, env);
        }
    };
    install_panic_fix();
    // `bnt banto home` runs from bnt self install on the real root. It does not open the real ledger, so it does not end
    // through finish (no flush_own); it reads the projects from the copy given with --ledger
    if cmd == Some(Cmd::Banto) && rest.first().map(String::as_str) == Some(names::BANTO_HOME_CMD) {
        return match crate::handoff::home::cmd_home(&rest[1..], env) {
            Ok(()) => 0,
            Err(f) => {
                print_fail(&f);
                f.code.exit()
            }
        };
    }
    let out = match cmd {
        None => {
            print!("{}", help());
            Ok(())
        }
        Some(c) => run(c, word.unwrap_or_default(), rest, env),
    };
    finish(out, cmd, rest, env)
}

/// Prints a failure (its JSON when asked, then the two stderr lines), sends what this call posted, and returns the exit
/// code.
fn finish(out: Res<()>, cmd: Option<Cmd>, rest: &[String], env: &Env) -> u8 {
    let code = match out {
        Ok(()) => 0,
        Err(f) => {
            if !cmd.is_some_and(|c| c.prints_own_fail_json(rest)) {
                crate::jsonout::print_fail(&f);
            }
            print_fail(&f);
            f.code.exit()
        }
    };
    // every call ends by sending what it posted and is still undelivered, once (not to the banto)
    deliver::flush_own(env);
    code
}

/// `bnt hook …`. The two internal commands that bnt self install and bnt-rollback call report failures by their exit code
/// and do not touch the ledger; every other hook exits 0 on a failure or a panic (2 only to wake).
fn hook_entry(rest: &[String], env: &Env) -> u8 {
    let internal: fn(&[String], &Env) -> Res<()> = match rest.split_first() {
        Some((h, _)) if h == names::HOOK_SYNC_SETTINGS => {
            |r, e| crate::agent::sync_settings(Config::load(e).agent_kind(e)?, r, e)
        }
        Some((h, _)) if h == names::HOOK_INSTALL_PLUGIN => {
            |r, e| crate::agent::install_plugin(Config::load(e).agent_kind(e)?, r, e)
        }
        _ => return hook::main(rest, env),
    };
    install_panic_fix();
    match internal(&rest[1..], env) {
        Ok(()) => 0,
        Err(f) => {
            print_fail(&f);
            f.code.exit()
        }
    }
}

fn unknown_command(word: &str) -> Fail {
    Fail::usage(
        format!("unknown command: {word}"),
        format!("see {BIN} --help"),
    )
}

#[expect(
    clippy::panic,
    reason = "a development-only seam: BANTO_DEV_PANIC=<command> panics on purpose, so tests see the fix line that \
              follows a panic (exit 101)"
)]
fn run(cmd: Cmd, word: &str, rest: &[String], env: &Env) -> Res<()> {
    if env.dev_enabled() && env.banto("DEV_PANIC") == Some(word) {
        panic!("test panic from {}", names::env_var("DEV_PANIC"));
    }
    match cmd {
        Cmd::Help => cmd_help(rest, env),
        Cmd::Version => cmd_version(rest),
        Cmd::Whoami => cmd_whoami(rest, env),
        Cmd::Next => crate::guide::cmd_next(rest, env),
        Cmd::Queue => crate::queue::cmd_queue(rest, env),
        Cmd::Backlog => crate::backlog::cmd_backlog(rest, env),
        Cmd::Ask => crate::ask::cmd_ask(rest, env),
        Cmd::Perm => cmd_perm(rest, env),
        Cmd::Events => crate::events::cmd_events(rest, env),
        Cmd::Post => cmd_post(rest, env),
        Cmd::Inbox => cmd_inbox(rest, env),
        Cmd::Done => cmd_done(rest, env),
        Cmd::Withdraw => cmd_withdraw(rest, env),
        Cmd::Show => cmd_show(rest, env),
        Cmd::Status => cmd_status(rest, env),
        Cmd::Banto => cmd_banto(rest, env),
        Cmd::Start => cmd_start(rest, env),
        Cmd::Reopen => cmd_reopen(rest, env),
        Cmd::Close => cmd_close(rest, env),
        Cmd::Pause => crate::pause::cmd_pause(rest, env),
        Cmd::Resume => crate::pause::cmd_resume(rest, env),
        Cmd::Go => crate::askall::cmd_go(rest, env),
        Cmd::Digest => crate::digest::cmd_digest(rest, env),
        Cmd::Finish => cmd_finish(rest, env),
        Cmd::Task => cmd_task(rest, env),
        Cmd::Note => cmd_note(rest, env),
        Cmd::Declare => cmd_declare(rest, env),
        Cmd::AskDelete => crate::askdel::cmd_ask_delete(rest, env),
        Cmd::Sdk => crate::sdk::cmd_sdk(rest, env),
        Cmd::Worker => crate::workercmd::cmd_worker(rest, env),
        Cmd::Reviewer => crate::workercmd::cmd_reviewer(rest, env),
        Cmd::Report => crate::workercmd::cmd_report(rest, env),
        Cmd::Verify => crate::workercmd::cmd_verify(rest, env),
        Cmd::Wait => crate::workercmd::cmd_wait(rest, env),
        Cmd::VerifyRun => crate::workercmd::cmd_verify_run(rest, env),
        Cmd::Slot => crate::slot::cmd_slot(rest, env),
        Cmd::Mcp => crate::mcpcheck::cmd_mcp(rest, env),
        Cmd::Merge => flowcmd::cmd_merge(rest, env),
        Cmd::Cleanup => flowcmd::cmd_cleanup(rest, env),
        Cmd::Pr => flowcmd::cmd_pr(rest, env),
        Cmd::Automerge => flowcmd::cmd_automerge(rest, env),
        Cmd::Sync => flowcmd::cmd_sync(rest, env),
        Cmd::Land => cmd_land(rest, env),
        Cmd::BranchRule => cmd_branch_rule(rest, env),
        Cmd::Doctor => cmd_doctor(rest, env),
        Cmd::Dev if env.dev_enabled() => cmd_dev(rest, env),
        // dev exists only in a development build; elsewhere it is no command
        Cmd::Dev => Err(unknown_command(word)),
    }
}

/// The topic of `bnt help`.
enum HelpTopic<'a> {
    All,
    AskRules { json: bool },
    Config { json: bool },
    Phase(&'a str),
}

impl<'a> HelpTopic<'a> {
    fn parse(rest: &'a [String]) -> Res<HelpTopic<'a>> {
        let json = |j: &[String]| match j {
            [] => Some(false),
            [j] if j == "--json" => Some(true),
            _ => None,
        };
        let topic = match rest {
            [] => Some(HelpTopic::All),
            [t, more @ ..] if t == names::HELP_ASK_RULES => {
                json(more).map(|json| HelpTopic::AskRules { json })
            }
            [t, more @ ..] if t == "config" => json(more).map(|json| HelpTopic::Config { json }),
            [t] if crate::guide::phase(t).is_some() => Some(HelpTopic::Phase(t)),
            _ => None,
        };
        topic.ok_or_else(|| {
            Fail::usage(
                format!("unknown help topic: {}", rest[0]),
                format!(
                    "{BIN} help [<phase>|{} [--json]|config [--json]] (phases: {})",
                    names::HELP_ASK_RULES,
                    crate::guide::PHASES
                        .iter()
                        .map(|p| p.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        })
    }
}

fn cmd_help(rest: &[String], env: &Env) -> Res<()> {
    match HelpTopic::parse(rest)? {
        HelpTopic::All => print!("{}", help()),
        HelpTopic::AskRules { json } => {
            let cfg = Config::load(env);
            let asks = Asks::open(env, &cfg, env.banto("JOB"));
            let role = env.banto("ROLE");
            if json {
                // read-only, for any role, also without a ledger; the head's schema is this version's
                let mut m = crate::jsonout::head_without_ledger();
                m.extend(config::ask_rules_json(&cfg, &asks, role));
                println!("{}", serde_json::Value::Object(m));
            } else {
                print!("{}", config::help_ask_rules(&cfg, &asks, role));
            }
        }
        HelpTopic::Config { json: false } => print!("{}", crate::configview::template()),
        // the UI reads the user language from here
        HelpTopic::Config { json: true } => {
            let cfg = Config::load(env);
            let mut m = crate::jsonout::head_without_ledger();
            m.extend(config::config_json(&cfg, env));
            m.insert("agent_kind".into(), cfg.agent_kind(env)?.as_str().into());
            println!("{}", serde_json::Value::Object(m));
        }
        HelpTopic::Phase(t) => print!("{}", crate::guide::help_phase(t)),
    }
    Ok(())
}
