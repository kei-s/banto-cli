//! What the personal config shows (the `bnt help config` template, the "limits" and "shell" lines of doctor). The reach
//! and shell lines are added here so that config.rs does not call reach or shell.

use crate::config::{self, Config};
use crate::env::Env;

/// The `bnt help config` template (only shown; no file is made). The tie lines come from [`crate::reach::ties`].
pub fn template() -> String {
    let ties: Vec<String> = crate::reach::ties().iter().map(|t| t.line()).collect();
    config::template_with(&ties)
}

/// The "limits" line of doctor ([`config::limits_head`]) and the "shell" line after it ([`crate::shell::doctor_line`]).
pub fn limits_line(cfg: &Config, env: &Env) -> String {
    format!(
        "{}\n{}",
        config::limits_head(cfg, env),
        crate::shell::doctor_line(env, cfg)
    )
}
