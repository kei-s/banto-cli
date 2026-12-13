//! The table of features and the settings they need.
//!
//! It decides in one place whether a feature that is off by default (VERIFY slots, approval delegation, …) is reachable
//! with the current config. The "unavailable" and "ties" lines of `bnt doctor` and the notes of the config template read
//! this table, and so do the final check and the test marks ([`features`], [`find`], [`unreachable`]).
//!
//! - [`FEATURES`]: the feature's name and id, the setting it needs, whether it is reachable, and the environment
//!   variables that tests use to override it
//! - [`TIES`]: settings that, once set, change another behavior for every job
//! - [`EXCLUDED`]: bool or number keys that default to false or off but only tune and do not switch a feature off (with
//!   the reason)

use crate::config::Config;
use crate::env::Env;
use crate::names;

#[derive(Debug, Clone, Copy)]
pub struct Feature {
    /// A short id (lowercase letters and -; `names::REACH_*`).
    pub id: &'static str,
    /// The name (for a command-line argument, [`Feature::label`] adds `--`).
    pub name: &'static str,
    pub flag: bool,
    /// The setting it needs (for example `[limits] verify_slots = 1 or more`).
    pub need: &'static str,
    pub reachable: fn(&Config, &Env) -> bool,
    /// The env suffixes that tests use to override the setting (for `names::env_var`; empty when only config.toml can set it).
    pub env: &'static [&'static str],
    /// The gate function (a `Config` method; the final check looks for calls to it in the added lines of the job's diff).
    pub gate: &'static str,
    /// The default constants that switch the feature off (`<name>_DEFAULT: bool = false` in src/config.rs; the final check
    /// looks for them in the diff).
    pub defaults: &'static [&'static str],
}

impl Feature {
    pub fn label(&self) -> String {
        if self.flag {
            format!("--{}", self.name)
        } else {
            self.name.to_string()
        }
    }

    pub fn is_reachable(&self, cfg: &Config, env: &Env) -> bool {
        (self.reachable)(cfg, env)
    }

    /// The text of the "unavailable" line of doctor (`<feature> (needs <setting>)`).
    pub fn unreachable_line(&self) -> String {
        format!("{} (needs {})", self.label(), self.need)
    }
}

/// One row of the ties table: once `when` is set and `and` holds, `effect` applies to every job.
#[derive(Debug, Clone, Copy)]
pub struct Tie {
    pub id: &'static str,
    pub when: &'static str,
    pub and: &'static str,
    pub effect: &'static str,
    pub off: &'static str,
    pub active: fn(&Config, &Env) -> bool,
    /// Not active now, but would be once `when` is set.
    pub armed: fn(&Config, &Env) -> bool,
}

impl Tie {
    pub fn line(&self) -> String {
        format!(
            "with {} and {}: {} (to turn off: {})",
            self.when, self.and, self.effect, self.off
        )
    }
}

pub const FEATURES: &[Feature] = &[
    // off by the default number or list, not a bool default, so defaults is empty
    Feature {
        id: names::REACH_VERIFY_SLOTS,
        name: "VERIFY slots (limit, queue and reservation of heavy checks run at once on the machine)",
        flag: false,
        need: "[limits] verify_slots = 1 or more",
        reachable: |c, e| !crate::slot::unlimited(c.verify_slots(e)),
        env: &[names::VERIFY_SLOTS],
        gate: "verify_slots",
        defaults: &[],
    },
    Feature {
        id: names::REACH_HEAVY_CMDS,
        name: "heavy check stop (pretool stops heavy_cmds not wrapped in bnt slot --)",
        flag: false,
        need: "[limits] heavy_cmds with one or more",
        reachable: |c, e| !c.heavy_cmds(e).is_empty(),
        env: &[names::HEAVY_CMDS],
        gate: "heavy_cmds",
        defaults: &[],
    },
    Feature {
        id: names::REACH_PROXY,
        name: "approval delegation",
        flag: false,
        need: names::REACH_PROXY_NEED,
        reachable: |c, _| c.has_proxy(),
        env: &[],
        gate: "has_proxy",
        defaults: &[],
    },
    // off by the default string dialog, not a bool default, so defaults is empty
    Feature {
        id: names::REACH_ASK_LEDGER,
        name: "ledger asks (the SDK banto puts asks with bnt ask, answered on UI cards)",
        flag: false,
        need: "[ask] channel = ledger",
        reachable: |c, e| c.ask_channel(e) == names::ASK_CHANNEL_LEDGER,
        env: &[names::ASK_CHANNEL],
        gate: "ask_channel",
        defaults: &[],
    },
    Feature {
        id: names::REACH_PERMISSION_UI,
        name: "permission prompts on the UI (the user answers an agent's permission prompt with bnt perm answer)",
        flag: false,
        need: "[permission] ui = true",
        reachable: |c, e| c.permission_ui(e),
        env: &[names::PERMISSION_UI],
        gate: "permission_ui",
        defaults: &["PERMISSION_UI_DEFAULT"],
    },
];

pub const TIES: &[Tie] = &[];

/// Setting keys not in the table, their default constants in src/config.rs (the final check skips them when it looks for
/// default-false constants in the diff) and why (they only tune, and switch no feature off).
pub const EXCLUDED: &[(&str, &str, &str)] = &[
    (
        "[limits] cargo_incremental",
        "CARGO_INCREMENTAL_DEFAULT",
        "tunes CARGO_INCREMENTAL of VERIFY and other children. Turns nothing off",
    ),
    (
        "[output] narration",
        "NARRATION_DEFAULT",
        "preference for narration on screen. false only adds the current rule (no narration) and turns nothing off",
    ),
];

pub fn features() -> &'static [Feature] {
    FEATURES
}

pub fn find(id: &str) -> Option<&'static Feature> {
    FEATURES.iter().find(|f| f.id == id)
}

pub fn unreachable(cfg: &Config, env: &Env) -> Vec<&'static Feature> {
    FEATURES
        .iter()
        .filter(|f| !f.is_reachable(cfg, env))
        .collect()
}

pub fn ties() -> &'static [Tie] {
    TIES
}

/// The "unavailable" and "ties" lines of doctor (never NG).
pub fn doctor_lines(cfg: &Config, env: &Env) -> Vec<String> {
    let mut v: Vec<String> = unreachable(cfg, env)
        .iter()
        .map(|f| format!("Unavailable: {}", f.unreachable_line()))
        .collect();
    for t in TIES {
        if (t.active)(cfg, env) {
            v.push(format!("Tie (in effect): {}", t.line()));
        } else if (t.armed)(cfg, env) {
            v.push(format!("Tie (in effect once set): {}", t.line()));
        }
    }
    v
}
