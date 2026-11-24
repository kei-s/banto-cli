//! `bnt-stats`: the read-only counts that watch decision quality. It only calls `stats::main`, which opens the ledger
//! read-only (it has no way to write it).

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A closed stdout (`bnt-stats | head -1`) ends quietly by SIGPIPE instead of a panic, as in bnt.
    // SAFETY: at the start of main before any thread, it only restores the default (no handler)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let env = banto_cli::env::Env::from_process();
    ExitCode::from(banto_cli::stats::main(&args, &env))
}
