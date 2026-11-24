/// The version: `<Cargo package version>+<short git hash>` (the hash comes from build.rs).
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "+", env!("BUILD_GIT_HASH"));
