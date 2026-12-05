//! The environment, read once. The process environment is copied one time and passed around from there, so tests can
//! give their own. The `BANTO_*` variables, the state root and the place of the config file are read and parsed here
//! into typed values, and nowhere else.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::error::{Fail, Res};
use crate::names;

/// The terminal ID that hc puts in the env of a terminal.
pub const HC_TERMINAL_VAR: &str = "HC_TERMINAL_ID";

#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: HashMap<String, String>,
}

/// Where the config file is, decided from the env (whether the file exists is not checked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigPlace {
    /// `BANTO_CONFIG=none`: no file; use the defaults.
    Off,
    /// `BANTO_CONFIG=<absolute path>`.
    Given(PathBuf),
    /// The default place under `XDG_CONFIG_HOME` or `HOME`.
    Default(PathBuf),
    /// Neither `BANTO_CONFIG` nor an absolute `XDG_CONFIG_HOME` nor `HOME`.
    Nowhere,
}

impl Env {
    pub fn from_process() -> Self {
        Env {
            vars: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
        }
    }

    pub fn from_pairs<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Env {
            vars: pairs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }
    }

    /// A copy with one variable replaced (a hook resolves its context with the session_id of its input).
    pub fn with(&self, key: &str, value: &str) -> Env {
        let mut e = self.clone();
        e.vars.insert(key.to_string(), value.to_string());
        e
    }

    /// Every variable (to give a child process the same env).
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.vars.iter()
    }

    /// The value of a variable. An empty value counts as not set.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    /// The value of `BANTO_<suffix>`.
    pub fn banto(&self, suffix: &str) -> Option<&str> {
        self.get(&names::env_var(suffix))
    }

    /// `BANTO_<suffix>` as a switch: `1`/`true` or `0`/`false` (spaces around are ignored). Any other value counts as
    /// not set, so the config or the default decides.
    pub fn banto_flag(&self, suffix: &str) -> Option<bool> {
        match self.banto(suffix)?.trim() {
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        }
    }

    /// `BANTO_<suffix>` as a number (spaces around are ignored). A value that does not parse counts as not set.
    pub fn banto_num<T: FromStr>(&self, suffix: &str) -> Option<T> {
        self.banto(suffix)?.trim().parse().ok()
    }

    pub fn home(&self) -> Res<PathBuf> {
        let home = self.get("HOME").ok_or_else(|| {
            Fail::context(
                "no HOME",
                "set HOME before calling (for tests, use a throwaway HOME)",
            )
        })?;
        Ok(PathBuf::from(home))
    }

    /// The place of the config file: `BANTO_CONFIG` (absolute, or `none`) → `$XDG_CONFIG_HOME/banto/config.toml`
    /// (only when absolute; a relative one is ignored, as XDG says) → `$HOME/.config/banto/config.toml`.
    /// A relative `BANTO_CONFIG` is a usage error.
    pub fn config_place(&self) -> Res<ConfigPlace> {
        if let Some(p) = self.banto(names::CONFIG) {
            if p == names::CONFIG_NONE {
                return Ok(ConfigPlace::Off);
            }
            let path = PathBuf::from(p);
            if !path.is_absolute() {
                let var = names::env_var(names::CONFIG);
                return Err(Fail::usage(
                    format!("{var} is not an absolute path: {p}"),
                    format!(
                        "set {var} to the absolute path of an existing file or {} (unset it to read the default place)",
                        names::CONFIG_NONE
                    ),
                ));
            }
            return Ok(ConfigPlace::Given(path));
        }
        let rel = Path::new(names::CONFIG_DIR).join(names::CONFIG_FILE);
        if let Some(x) = self.get(names::XDG_CONFIG_HOME_VAR).map(PathBuf::from)
            && x.is_absolute()
        {
            return Ok(ConfigPlace::Default(x.join(rel)));
        }
        Ok(match self.home() {
            Ok(h) => ConfigPlace::Default(h.join(names::XDG_CONFIG_DEFAULT_REL).join(rel)),
            Err(_) => ConfigPlace::Nowhere,
        })
    }

    /// The state root (`BANTO_ROOT`, or else `$HOME/<STATE_ROOT_REL>`).
    pub fn state_root(&self) -> Res<PathBuf> {
        let root = match self.banto(names::ROOT) {
            Some(r) => {
                let p = PathBuf::from(r);
                if !p.is_absolute() {
                    let var = names::env_var(names::ROOT);
                    return Err(Fail::usage(
                        format!("{var} is not an absolute path: {r}"),
                        format!("set {var} to an absolute path"),
                    ));
                }
                p
            }
            None => self.home()?.join(names::STATE_ROOT_REL),
        };
        // A development build must not open the production root, however the root was chosen. Nothing under the root
        // is touched, and there is no way around it: only a binary under releases opens the production root.
        // A test names its throwaway HOME as one more production home (BANTO_DEV_PROD_HOME, only with `BANTO_DEV=1`):
        // it only adds a refusal.
        let exe = std::env::current_exe().ok().map(|p| canon_lenient(&p));
        let dev_home = if self.dev_enabled() {
            self.banto(names::DEV_PROD_HOME).map(PathBuf::from)
        } else {
            None
        };
        let homes = passwd_home().into_iter().chain(dev_home);
        let canon_root = canon_lenient(&root);
        if let Some(exe) = exe
            && homes.map(|p| canon_lenient(&p)).any(|pw| {
                refuses_root(
                    &exe,
                    &canon_root,
                    &canon_lenient(&pw.join(names::STATE_ROOT_REL)),
                    &canon_lenient(&pw.join(names::RELEASES_REL)),
                )
            })
        {
            return Err(Fail::context(
                format!(
                    "a development {} ({}) does not open the production root ({})",
                    names::BIN,
                    exe.display(),
                    root.display()
                ),
                format!(
                    "to try it, run with {}=<throwaway> HOME=<throwaway>. For the production ledger, use ~/{}",
                    names::env_var(names::ROOT),
                    names::BIN_LINK_REL
                ),
            ));
        }
        Ok(root)
    }

    /// Whether the test doors are open (`BANTO_DEV=1`).
    pub fn dev_enabled(&self) -> bool {
        self.banto(names::DEV) == Some("1")
    }
}

/// Whether a development build refuses the root (a plain decision; the caller canonicalizes the paths).
/// It refuses when the chosen `root` is the production root `prod_root` (passwd home/`STATE_ROOT_REL`) and the binary
/// `exe` is not under `releases` (passwd home/`RELEASES_REL`, including the `.stage.*` folders there).
pub fn refuses_root(exe: &Path, root: &Path, prod_root: &Path, releases: &Path) -> bool {
    root == prod_root && !exe.starts_with(releases)
}

/// canonicalize, also for a path that does not exist yet: the longest existing head is canonicalized and the rest is
/// added as written (`.` dropped, `..` goes up one). So symlinks, a trailing `/`, `..` and a root that does not exist
/// yet still compare equal.
fn canon_lenient(p: &Path) -> PathBuf {
    use std::path::Component;
    let comps: Vec<Component> = p.components().collect();
    for k in (1..=comps.len()).rev() {
        let head: PathBuf = comps[..k].iter().collect();
        if let Ok(mut out) = std::fs::canonicalize(&head) {
            for c in &comps[k..] {
                match c {
                    Component::ParentDir => {
                        out.pop();
                    }
                    Component::CurDir => {}
                    c => out.push(c),
                }
            }
            return out;
        }
    }
    p.to_path_buf()
}

/// The passwd home (pw_dir of `getpwuid_r(getuid())`). HOME can be anything; this is the real home.
fn passwd_home() -> Option<PathBuf> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0 as libc::c_char; 16 * 1024];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: buf and pw live for the whole call, and out points to &pw only on success.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut pw,
            buf.as_mut_ptr(),
            buf.len(),
            &mut out,
        )
    };
    if rc != 0 || out.is_null() || pw.pw_dir.is_null() {
        return None;
    }
    // SAFETY: pw_dir is a NUL-terminated string inside buf.
    let dir = unsafe { CStr::from_ptr(pw.pw_dir) };
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn env(pairs: &[(&str, &str)]) -> Env {
        Env::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn a_development_build_refuses_the_production_root_however_it_is_chosen() {
        let prod = Path::new("/home/user/.local/state/banto");
        let rels = Path::new("/home/user/.local/share/banto/releases");
        let dev = Path::new("/home/user/src/app/target/debug/bnt");
        let rel = Path::new("/home/user/.local/share/banto/releases/abc123/bnt");
        let stage = Path::new("/home/user/.local/share/banto/releases/.stage.42/bnt");
        // Development build, BANTO_ROOT set to the production root: refused.
        assert!(refuses_root(
            dev,
            Path::new("/home/user/.local/state/banto"),
            prod,
            rels
        ));
        // Development build, a throwaway root: allowed.
        assert!(!refuses_root(dev, Path::new("/tmp/sb/root"), prod, rels));
        // A release (also a stage folder) on the production root: allowed.
        assert!(!refuses_root(rel, prod, prod, rels));
        assert!(!refuses_root(stage, prod, prod, rels));
    }

    #[test]
    fn the_state_root_must_be_absolute() {
        let e = env(&[("HOME", "/tmp/h"), ("BANTO_ROOT", "rel/root")]);
        assert_eq!(e.state_root().unwrap_err().code.exit(), 2);
        let e = env(&[("HOME", "/tmp/h"), ("BANTO_ROOT", "/tmp/sb/root")]);
        assert_eq!(e.state_root().unwrap(), PathBuf::from("/tmp/sb/root"));
        let e = env(&[("HOME", "/tmp/h")]);
        assert_eq!(
            e.state_root().unwrap(),
            PathBuf::from("/tmp/h/.local/state/banto")
        );
    }

    #[test]
    fn switches_and_numbers_that_do_not_parse_count_as_not_set() {
        let e = env(&[
            ("BANTO_A", " true "),
            ("BANTO_B", "0"),
            ("BANTO_C", "yes"),
            ("BANTO_N", " 42 "),
            ("BANTO_M", "4x"),
            ("BANTO_E", ""),
        ]);
        assert_eq!(e.banto_flag("A"), Some(true));
        assert_eq!(e.banto_flag("B"), Some(false));
        assert_eq!(e.banto_flag("C"), None);
        assert_eq!(e.banto_flag("E"), None);
        assert_eq!(e.banto_num::<u32>("N"), Some(42));
        assert_eq!(e.banto_num::<u32>("M"), None);
        assert_eq!(e.banto_num::<u32>("E"), None);
        assert_eq!(e.banto_num::<u32>("MISSING"), None);
    }

    #[test]
    fn the_config_place_follows_banto_config_then_xdg_then_home() {
        let given = env(&[
            ("BANTO_CONFIG", "/tmp/c.toml"),
            ("XDG_CONFIG_HOME", "/tmp/x"),
            ("HOME", "/tmp/h"),
        ]);
        assert_eq!(
            given.config_place().unwrap(),
            ConfigPlace::Given(PathBuf::from("/tmp/c.toml"))
        );
        let off = env(&[("BANTO_CONFIG", "none"), ("HOME", "/tmp/h")]);
        assert_eq!(off.config_place().unwrap(), ConfigPlace::Off);
        let relative = env(&[("BANTO_CONFIG", "c.toml"), ("HOME", "/tmp/h")]);
        assert_eq!(relative.config_place().unwrap_err().code.exit(), 2);
        let xdg = env(&[("XDG_CONFIG_HOME", "/tmp/x"), ("HOME", "/tmp/h")]);
        assert_eq!(
            xdg.config_place().unwrap(),
            ConfigPlace::Default(PathBuf::from("/tmp/x/banto/config.toml"))
        );
        let relative_xdg = env(&[("XDG_CONFIG_HOME", "x"), ("HOME", "/tmp/h")]);
        assert_eq!(
            relative_xdg.config_place().unwrap(),
            ConfigPlace::Default(PathBuf::from("/tmp/h/.config/banto/config.toml"))
        );
        assert_eq!(env(&[]).config_place().unwrap(), ConfigPlace::Nowhere);
    }
}
