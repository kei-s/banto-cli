pub mod brief;
pub mod briefcheck;
pub mod env;
pub mod error;
pub mod guard;
pub mod langcheck;
pub mod limits;
pub mod names;
pub mod sha;
pub mod sys;
pub mod timefmt;

/// The version: `<Cargo package version>+<short git hash>` (the hash comes from build.rs).
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("BUILD_GIT_HASH"));
