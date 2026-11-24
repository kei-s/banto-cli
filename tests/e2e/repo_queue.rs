//! Scenario 4: start from the queue. The banto queues the job with queue add, sees the item it can start in queue
//! next, and starts it with start --from-queue <ID>. The rest is the plain scenario (repo_plain).

use crate::acts::*;
use crate::repo_plain::after_start;
use crate::stage::{Step, Who, World, play};

/// The banto queues the job with the same arguments as start.
fn queue_add(w: &mut World) {
    let mut args = vec!["queue".to_string(), "add".to_string()];
    args.extend(start_args(w, "repo", &[]));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    w.bnt(Who::Banto, &args, Some("add b.txt\n"));
}

/// The banto reads the head it can start from queue next ([`banto_cli::queue::CAN_START_MARK`]) and starts it.
fn start_from_queue(w: &mut World) {
    let o = w.bnt(Who::Banto, &["queue", "next"], None);
    let id = o
        .stdout
        .lines()
        .find_map(|l| l.strip_prefix(banto_cli::queue::CAN_START_MARK))
        .and_then(|l| l.split_whitespace().next())
        .map(str::to_string)
        .unwrap_or_else(|| w.fail("no \"Can start: <ID>\" in queue next"));
    w.bnt(Who::Banto, &["start", "--from-queue", &id], None);
    w.boot(Who::Lead);
}

#[rustfmt::skip]
const START: &[Step] = &[
    Step { name: "banto queues the job", who: Who::Banto, phase: "banto", act: queue_add },
    Step { name: "banto starts from the queue", who: Who::Banto, phase: "banto", act: start_from_queue },
];

#[test]
fn queued_repo_job_starts_from_queue_and_runs_to_finish() {
    let mut w = World::new();
    play(&mut w, START);
    after_start(&mut w);
}
