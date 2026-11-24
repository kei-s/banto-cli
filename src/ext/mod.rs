//! Tools that run outside processes: [`proc`] (how to start them and their limits), [`git`] and [`gh`] (reading
//! `gh pr view`). They do not read the ledger; what reads the ledger and then runs git or gh stays in [`crate::flow`].

pub mod gh;
pub mod git;
pub mod proc;
