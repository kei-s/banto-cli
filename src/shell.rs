//! The shell that starts commands, and the list of shell names.
//!
//! Role terminals, the SDK host (`<sh> -lic '"$@"; exec "$0" -li' <sh> env …`), SETUP, VERIFY and `bnt slot`
//! (`<sh> -lic <command>`) all use the shell from [`resolve`]. The order is `BANTO_SHELL` (empty counts as unset), the
//! top-level `shell` of the config, `$SHELL` (only an absolute path whose name is one of [`POSIX`]), then [`FALLBACK`].
//! `BANTO_SHELL` and the config are explicit, so they are used as they are.

use std::path::Path;

use crate::config::Config;
use crate::env::Env;
use crate::names;

/// Shell names: the hook skips them when it looks for the claude pid, and pretool reads the body of their `-c`.
pub const NAMES: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];
/// The names in [`NAMES`] that understand `"$@"; exec "$0" -li` and `set +m` (the ones `$SHELL` may name).
pub const POSIX: &[&str] = &["sh", "bash", "zsh", "dash", "ksh"];
pub const FALLBACK: &str = "/bin/sh";
/// The `-lic` body for terminals and hosts: run the arguments, then keep a login shell open.
pub const KEEP_OPEN: &str = r#""$@"; exec "$0" -li"#;

/// Where the shell came from (the "shell" line of doctor).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Env,
    Config,
    Login,
    Default,
}

impl Origin {
    pub fn word(self) -> String {
        match self {
            Origin::Env => names::env_var(names::SHELL),
            Origin::Config => format!("config {}", names::CONFIG_KEY_SHELL),
            Origin::Login => names::LOGIN_SHELL_VAR.into(),
            Origin::Default => "default".into(),
        }
    }
}

fn login_ok(v: &str) -> bool {
    let p = Path::new(v);
    p.is_absolute()
        && p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| POSIX.contains(&n))
}

pub fn resolve(env: &Env, cfg: &Config) -> (String, Origin) {
    if let Some(v) = env.banto(names::SHELL) {
        return (v.to_string(), Origin::Env);
    }
    if let Some(v) = cfg.shell() {
        return (v.to_string(), Origin::Config);
    }
    if let Some(v) = env.get(names::LOGIN_SHELL_VAR).filter(|v| login_ok(v)) {
        return (v.to_string(), Origin::Login);
    }
    (FALLBACK.to_string(), Origin::Default)
}

pub fn of(env: &Env) -> String {
    resolve(env, &Config::load(env)).0
}

/// The head of a terminal or host start (`<sh> -lic '"$@"; exec "$0" -li' <sh>`; `env …` follows).
pub fn launch_head(env: &Env) -> [String; 4] {
    let sh = of(env);
    [sh.clone(), "-lic".into(), KEEP_OPEN.into(), sh]
}

pub fn doctor_line(env: &Env, cfg: &Config) -> String {
    let (sh, o) = resolve(env, cfg);
    format!("Shell: {sh} ({})", o.word())
}
