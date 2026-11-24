//! At report time, finds the processes left under the reporter's claude (in another process group). It is not a gate:
//! only a warning and events (the exit code does not change).
//!
//! - the reporter's claude: of the claude pids of the own role in the ledger (same job and role, kept by
//!   session-start), the one in `CLAUDE_PID` of the environment, else the one found by following the ancestors of report
//!   up to [`ANCESTOR_MAX`] steps (the same match as the role check of pretool). Nothing is said when none is found
//! - left over: descendants of claude whose pgid is neither claude's nor report's own. report itself and its ancestors
//!   are left out. caffeinate (Claude Code starts it to keep the machine awake) and MCP servers ([`is_excluded`]) are
//!   left out, and their descendants are not followed
//! - ps is read once as `-A -o pid=,ppid=,pgid=,etime=,command=` (a form that works on both macOS and Linux)

use std::collections::{HashMap, HashSet};
use std::process::Stdio;

use crate::context::Role;
use crate::env::Env;
use crate::pretool::{ANCESTOR_MAX, CLAUDE_PID_VAR};

/// How many to show in the warning and events (more only adds the count).
pub const SHOW_MAX: usize = 10;
/// How many characters of a command the warning shows.
const CMD_MAX: usize = 120;

/// One line of ps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// Elapsed time (the etime form of ps, `[[dd-]hh:]mm:ss`).
    pub etime: String,
    pub command: String,
}

/// Reads the output of `ps -A -o pid=,ppid=,pgid=,etime=,command=` (lines it cannot read are skipped).
fn parse_ps(out: &str) -> Vec<Proc> {
    out.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let pgid = it.next()?.parse().ok()?;
            let etime = it.next()?.to_string();
            let command = it.collect::<Vec<_>>().join(" ");
            Some(Proc {
                pid,
                ppid,
                pgid,
                etime,
                command,
            })
        })
        .collect()
}

fn ps() -> Option<Vec<Proc>> {
    let o = crate::hook::tool("ps")?
        .args(["-A", "-o", "pid=,ppid=,pgid=,etime=,command="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| parse_ps(&String::from_utf8_lossy(&o.stdout)))
}

/// Processes not counted as left over: the first word is caffeinate, or the command holds `mcp` or
/// `modelcontextprotocol` (any case; MCP servers start through npx, uvx, node, python and more, so part of the name is
/// matched).
fn is_excluded(command: &str) -> bool {
    let first = command.split_whitespace().next().unwrap_or_default();
    let base = first.rsplit('/').next().unwrap_or_default();
    if base == "caffeinate" {
        return true;
    }
    let low = command.to_lowercase();
    low.contains("mcp") || low.contains("modelcontextprotocol")
}

/// The descendants of `claude` that are left over (in pid order). `me` is report's own pid and `my_pgid` its pgid.
pub fn strays(procs: &[Proc], claude: u32, me: u32, my_pgid: u32) -> Vec<Proc> {
    let by_pid: HashMap<u32, &Proc> = procs.iter().map(|p| (p.pid, p)).collect();
    let Some(cl) = by_pid.get(&claude) else {
        return Vec::new();
    };
    let claude_pgid = cl.pgid;
    // leave out report itself and its ancestors (the shell of the Bash tool, …)
    let mut mine = HashSet::new();
    let mut p = me;
    for _ in 0..64 {
        if !mine.insert(p) {
            break;
        }
        match by_pid.get(&p) {
            Some(x) if x.ppid > 1 => p = x.ppid,
            _ => break,
        }
    }
    let mut children: HashMap<u32, Vec<&Proc>> = HashMap::new();
    for p in procs {
        children.entry(p.ppid).or_default().push(p);
    }
    let mut out = Vec::new();
    let mut stack = vec![claude];
    let mut seen = HashSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        for c in children.get(&pid).into_iter().flatten() {
            if c.pid == pid || is_excluded(&c.command) {
                continue;
            }
            stack.push(c.pid);
            if !mine.contains(&c.pid) && c.pgid != claude_pgid && c.pgid != my_pgid {
                out.push((*c).clone());
            }
        }
    }
    out.sort_by_key(|p| p.pid);
    out
}

/// The pid of the reporter's claude: of the pids of the own role in the ledger, the one in `CLAUDE_PID`, else the one
/// among the ancestors of report (following the parents in `procs`).
fn reporter_claude(candidates: &HashSet<u32>, env: &Env, procs: &[Proc], me: u32) -> Option<u32> {
    if let Some(p) = env
        .get(CLAUDE_PID_VAR)
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|p| candidates.contains(p))
    {
        return Some(p);
    }
    let parent: HashMap<u32, u32> = procs.iter().map(|p| (p.pid, p.ppid)).collect();
    let mut pid = me;
    for _ in 0..ANCESTOR_MAX {
        pid = *parent.get(&pid)?;
        if pid <= 1 {
            return None;
        }
        if candidates.contains(&pid) {
            return Some(pid);
        }
    }
    None
}

/// The processes left under the claude of the reporter (`job`, `role`). Takes the ledger's list of pids
/// (`context::worker_pids`). Empty when claude is not found or ps cannot be read.
pub fn find(pids: &HashMap<u32, (String, Role)>, job: &str, role: &Role, env: &Env) -> Vec<Proc> {
    let candidates: HashSet<u32> = pids
        .iter()
        .filter(|(_, (r, ro))| r == job && ro == role)
        .map(|(p, _)| *p)
        .collect();
    if candidates.is_empty() {
        return Vec::new();
    }
    let Some(procs) = ps() else {
        return Vec::new();
    };
    let me = std::process::id();
    let Some(claude) = reporter_claude(&candidates, env, &procs, me) else {
        return Vec::new();
    };
    // SAFETY: getpgrp takes no arguments and cannot fail
    let Ok(my_pgid) = u32::try_from(unsafe { libc::getpgrp() }) else {
        return Vec::new();
    };
    strays(&procs, claude, me, my_pgid)
}

/// The command as shown in the warning line (up to [`CMD_MAX`] characters).
pub fn short_cmd(command: &str) -> String {
    let mut s: String = command.chars().take(CMD_MAX).collect();
    if command.chars().count() > CMD_MAX {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, ppid: u32, pgid: u32, cmd: &str) -> Proc {
        Proc {
            pid,
            ppid,
            pgid,
            etime: "01:02".into(),
            command: cmd.into(),
        }
    }

    #[test]
    fn parse_ps_reads_fields_and_keeps_spaces_in_command() {
        let v = parse_ps("  10   1  10 1-02:03:04 /bin/sh -c echo  hi\nbad line\n");
        assert_eq!(
            v,
            vec![Proc {
                pid: 10,
                ppid: 1,
                pgid: 10,
                etime: "1-02:03:04".into(),
                command: "/bin/sh -c echo hi".into(),
            }]
        );
    }

    #[test]
    fn strays_are_other_groups_under_claude_except_mine_and_excluded() {
        let procs = vec![
            p(100, 1, 100, "claude"),
            // in claude's group
            p(101, 100, 100, "caffeinate -i -t 300"),
            p(102, 100, 100, "node helper"),
            // report's Bash (its own group)
            p(200, 100, 200, "/bin/zsh -c bnt report"),
            p(201, 200, 200, "bnt report"),
            // left over (another group) and its child
            p(300, 100, 300, "/bin/zsh -c sleep 600"),
            p(301, 300, 300, "sleep 600"),
            // another group under a child in the same group
            p(400, 102, 400, "cargo test"),
            // left out: an MCP server and its child, caffeinate
            p(500, 100, 500, "npx -y @modelcontextprotocol/server-x"),
            p(501, 500, 501, "node server"),
            p(600, 100, 600, "/usr/bin/caffeinate -i"),
            p(700, 100, 700, "uvx some-mcp-server"),
            // not a descendant of claude
            p(900, 1, 900, "other"),
        ];
        let got: Vec<u32> = strays(&procs, 100, 201, 200)
            .iter()
            .map(|p| p.pid)
            .collect();
        assert_eq!(got, vec![300, 301, 400]);
        // empty when claude is not in the table
        assert!(strays(&procs, 999, 201, 200).is_empty());
    }

    #[test]
    fn excluded_names() {
        assert!(is_excluded("caffeinate -i -t 300"));
        assert!(is_excluded("/usr/bin/caffeinate"));
        assert!(is_excluded("node /x/github-MCP-server/index.js"));
        assert!(!is_excluded("sleep 600"));
        assert!(!is_excluded("/bin/sh -c caffeinated-thing"));
    }
}
