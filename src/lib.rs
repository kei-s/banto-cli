pub mod agent;
pub mod alarm;
pub mod apprledger;
pub mod apprnotice;
pub mod approval;
pub mod ask;
pub mod askall;
pub mod askdel;
pub mod askrelay;
pub mod backlog;
pub mod basesha;
pub mod branchrule;
pub mod brief;
pub mod briefcheck;
pub mod bundle;
pub mod cli;
pub mod config;
pub mod configview;
pub mod context;
pub mod ctx;
pub mod decisions;
pub mod delegate;
pub mod deliver;
pub mod digest;
pub mod env;
pub mod error;
pub mod events;
pub mod exceptions;
pub mod ext;
pub mod external;
pub mod flow;
pub mod flowcmd;
pub mod follow;
pub mod ground;
pub mod guard;
pub mod guide;
pub mod handoff;
pub mod hc;
pub mod heldpr;
pub mod hint;
pub mod hook;
pub mod jobstate;
pub mod jsonout;
pub mod langcheck;
pub mod launch;
pub mod ledger;
pub mod lifecycle;
pub mod limits;
pub mod loadgate;
pub mod mcpcheck;
pub mod mergeask;
pub mod message;
pub mod messageview;
pub mod names;
pub mod nextcheck;
pub mod num;
pub mod optable;
pub mod pause;
pub mod perm;
pub mod permnotice;
pub mod pretool;
pub mod prfeedback;
pub mod queue;
pub mod reach;
pub mod reachfinal;
pub mod readers;
pub mod recordcheck;
pub mod records;
pub mod repocheck;
pub mod repofile;
pub mod report;
pub mod reportdoc;
pub mod roallow;
pub mod sdk;
pub mod sha;
pub mod shell;
pub mod slot;
pub mod slotq;
pub mod space;
pub mod startargs;
pub mod stats;
pub mod steps;
pub mod stray;
pub mod sync;
pub mod sys;
#[cfg(test)]
pub mod testdir;
pub mod timefmt;
pub mod verify;
pub mod wait;
pub mod wake;
pub mod word;
pub mod workercmd;
pub mod workers;

/// The Cargo package version.
pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The short git hash (from build.rs).
pub const GIT_HASH: &str = env!("BUILD_GIT_HASH");
/// The version: `<Cargo package version>+<short git hash>` (the hash comes from build.rs).
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("BUILD_GIT_HASH"));

/// The content of `bnt version --json`: the head that opens no ledger ([`jsonout::head_without_ledger`]); `schema` is
/// the ledger version this bnt writes.
pub fn version_json() -> serde_json::Value {
    let mut m = jsonout::head_without_ledger();
    m.insert("name".into(), names::CRATE.into());
    m.insert("bin".into(), names::BIN.into());
    m.insert("version".into(), PKG_VERSION.into());
    m.insert("git".into(), GIT_HASH.into());
    serde_json::Value::Object(m)
}
