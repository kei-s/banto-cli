//! The files that `bnt self install` writes out of the binary: the guides, the plugin, the sdk-host sources, the
//! rollback script and the fake hc of the smoke test. The release archive holds only the binaries (the dist installer
//! drops everything else), so they are built in. This list and the plugin files of each agent
//! ([`crate::agent::plugin_files`]) are the only places that name them; a test checks that [`files`] is the same as the
//! tree.

/// One built-in file: its path in the repository, its text, and whether it is written as an executable.
pub struct File {
    pub path: &'static str,
    pub text: &'static str,
    pub exec: bool,
}

/// One [`File`] of the repository path `$path` (relative to the crate root).
macro_rules! embed {
    ($path:literal, $exec:literal) => {
        $crate::bundle::File {
            path: $path,
            text: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $path)),
            exec: $exec,
        }
    };
}
pub(crate) use embed;

/// The folder of the guides (each `*.md` in it goes to `~/DOCS_DIR_REL`).
pub const DOCS_DIR: &str = "share/docs/";
/// The folder of the plugin (`~/PLUGIN_DIR_REL`; `@HOME@` in its hooks.json is replaced).
pub const PLUGIN_DIR: &str = "share/plugin/";
/// The folder of the Agent SDK host (only `package.json`, `bin/`, `src/` and `launcher/`).
pub const SDK_HOST_DIR: &str = "sdk-host/";
/// The rollback script (`~/ROLLBACK_REL`).
pub const ROLLBACK: File = embed!("scripts/bnt-rollback", true);
/// The fake hc of the smoke test (`@DIR@`, `@HERDR_TAB@` and `@HERDR_SPACE@` are replaced).
pub const FAKE_HC: File = embed!("tests/common/fake-hc.sh", true);

/// The built-in files that do not depend on the agent, in byte order of the path.
const FILES: &[File] = &[
    ROLLBACK,
    embed!("sdk-host/bin/bnt-sdk-host", true),
    embed!("sdk-host/launcher/bnt-sdk-host", true),
    embed!("sdk-host/package.json", false),
    embed!("sdk-host/src/host.ts", false),
    embed!("sdk-host/src/main.ts", false),
    embed!("share/docs/ask-rules.md", false),
    embed!("share/docs/banto.md", false),
    embed!("share/docs/brief.md", false),
    embed!("share/docs/lead-decision.md", false),
    embed!("share/docs/lead-finish.md", false),
    embed!("share/docs/lead-install.md", false),
    embed!("share/docs/lead-merge.md", false),
    embed!("share/docs/lead-start.md", false),
    embed!("share/docs/lead-workers.md", false),
    embed!("share/docs/lead.md", false),
    embed!("share/docs/reviewer.md", false),
    embed!("share/docs/worker.md", false),
    FAKE_HC,
];

/// Every built-in file: those above and the plugin files of every agent.
pub fn files() -> impl Iterator<Item = &'static File> {
    FILES.iter().chain(crate::agent::plugin_files())
}

/// The files under `dir` (one of the folder constants above), with the path after `dir`.
pub fn under(dir: &'static str) -> impl Iterator<Item = (&'static str, &'static File)> {
    files().filter_map(move |f| f.path.strip_prefix(dir).map(|rest| (rest, f)))
}
