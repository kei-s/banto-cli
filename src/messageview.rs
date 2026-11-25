//! How messages are shown: the result lines of `post` and the inbox of the roles other than the banto. Used by cli and by
//! askdel and workercmd.

use crate::context::Ctx;
use crate::deliver::Delivery;
use crate::error::{Code, Res};
use crate::message::{self, Posted};
use crate::names::{self, BIN};

pub(crate) fn print_post(r: &message::PostResult, d: &Delivery) {
    match r.posted {
        Posted::New(id) => println!(
            "{}{id} ({} → {}). State: {}",
            names::POSTED_MARK,
            r.kind,
            r.recipient,
            r.state.label()
        ),
        Posted::Rerun(id) => println!(
            "{}{id} ({}. Rerun: same as before). State: {}",
            names::POSTED_MARK,
            r.kind,
            r.state.label()
        ),
    }
    for n in &r.notes {
        println!("{n}");
    }
    println!("{}", d.line());
    println!("{}{}", names::NEXT_MARK, r.next);
}

/// The inbox of a role other than the banto: the bodies, the transitions and the remaining lines (each ends with a
/// newline), then the last `Next:` line. Marks the messages read at the same time as [`message::inbox_claim`].
pub(crate) fn worker_inbox(
    l: &mut crate::ledger::Ledger,
    ctx: &Ctx,
    full: bool,
) -> Res<(String, String)> {
    let res = match l.write(|tx| message::inbox_claim(tx, ctx)) {
        Ok(r) => r,
        Err(f) if f.code == Code::Full => l.read(|tx| message::inbox_peek(tx, ctx))?,
        Err(f) => return Err(f),
    };
    let mut out = inbox_bodies(&res);
    out.push_str(&inbox_tail(&res, full));
    Ok((out, inbox_next(&res)))
}

/// The bodies of the messages `res` shows, as `bnt inbox` prints them (each ends with a newline). A lead's wait prints
/// these, then marks them read ([`message::inbox_mark`]), then prints [`inbox_tail`].
pub(crate) fn inbox_bodies(res: &message::InboxResult) -> String {
    res.shown
        .iter()
        .filter(|s| !s.bundled)
        .map(|s| s.text.as_str())
        .collect()
}

/// The lines of inbox after the bodies: the transitions, a read that was not recorded, and what is left.
pub(crate) fn inbox_tail(res: &message::InboxResult, full: bool) -> String {
    let mut out = String::new();
    for t in &res.transitions {
        out.push_str(&format!("{t}\n"));
    }
    if res.read_unrecorded {
        out.push_str(&format!(
            "read not recorded (cannot write the ledger; the next {BIN} inbox shows it again)\n"
        ));
    }
    let shown = res.shown.len();
    if res.deferred > 0 {
        out.push_str(&format!(
            "Showed {shown} unread ({} left for the next {BIN} inbox)\n",
            res.deferred
        ));
    } else if full {
        out.push_str(&format!("Showed {shown} unread (0 left)\n"));
    }
    out
}

fn inbox_next(res: &message::InboxResult) -> String {
    let next = if res.deferred > 0 {
        format!("read the rest with {BIN} inbox")
    } else if !res.shown.is_empty() {
        "go on as the message says".to_string()
    } else {
        "nothing to do".to_string()
    };
    format!("{}{next}", names::NEXT_MARK)
}
