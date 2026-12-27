//! The exceptions that the content of a change hits (`src/exceptions.rs`): one table of changes, each a small git
//! repository with a commit before and a commit after, read through the entry function.

// clippy's allow-*-in-tests covers only #[test] functions; the helpers of a test binary are test code too
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;

use banto_cli::exceptions::{Kind, Repository, SettingsScope, Visibility, hits};
use common::*;

const PUBLIC: Repository = Repository {
    visibility: Visibility::Other,
    settings: SettingsScope::Repository,
};
const PRIVATE: Repository = Repository {
    visibility: Visibility::OwnPrivate,
    settings: SettingsScope::Repository,
};
const HOME: Repository = Repository {
    visibility: Visibility::Other,
    settings: SettingsScope::Home,
};

const WF: &str = ".github/workflows/ci.yml";
const TF: &str = "main.tf";
const RULES: &str = "policies/limits.json";
const CLAUDE: &str = ".claude/settings.json";

/// A tree: path and content of each file.
type Files = Vec<(&'static str, String)>;

struct Case {
    name: &'static str,
    repository: Repository,
    old: Files,
    new: Files,
    want: Vec<Kind>,
}

fn case(name: &'static str, r: Repository, old: Files, new: Files, want: &[Kind]) -> Case {
    Case {
        name,
        repository: r,
        old,
        new,
        want: want.to_vec(),
    }
}

/// Writes a repository `repo` with the given commits, all by one git process: branch, parent branch, files.
fn write_repo(s: &Sandbox, commits: &[(String, Option<String>, &Files)]) -> PathBuf {
    let dir = s.dir.join("repo");
    init_repo(&s.dir, &path_with_git(), &dir, "main");
    let mut stream = String::new();
    for (branch, parent, files) in commits {
        stream += &format!("commit refs/heads/{branch}\ncommitter Test <> 0 +0000\ndata 0\n");
        if let Some(p) = parent {
            stream += &format!("from refs/heads/{p}\n");
        }
        stream += "deleteall\n";
        for (path, text) in *files {
            stream += &format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len());
        }
    }
    let mut child = git_cmd(&s.dir, &path_with_git())
        .arg("-C")
        .arg(&dir)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(stream.as_bytes()).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success());
    dir
}

/// Checks the kinds of the hits of every case, each kind once.
fn check(cases: &[Case]) {
    let s = Sandbox::new();
    let commits: Vec<_> = cases
        .iter()
        .enumerate()
        .flat_map(|(n, c)| {
            let old = format!("old{n}");
            [
                (old.clone(), None, &c.old),
                (format!("new{n}"), Some(old), &c.new),
            ]
        })
        .collect();
    let dir = write_repo(&s, &commits);
    let mut wrong = Vec::new();
    for (n, c) in cases.iter().enumerate() {
        let got = hits(&dir, &format!("old{n}"), &format!("new{n}"), c.repository).unwrap();
        let mut kinds: Vec<Kind> = got.iter().map(|h| h.kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        if kinds != c.want {
            wrong.push(format!("{}: want {:?}, got {got:?}", c.name, c.want));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn f(path: &'static str, text: impl Into<String>) -> Files {
    vec![(path, text.into())]
}

/// A workflow with one job: `top` before `on:`, `job` inside the job.
fn wf(top: &str, job: &str) -> Files {
    f(
        WF,
        format!("{top}on: pull_request\njobs:\n  x:\n    runs-on: ubuntu-latest\n{job}"),
    )
}

fn env(value: &str) -> String {
    format!("    steps:\n      - run: echo\n        env:\n          T: {value}\n")
}

fn policy(body: &str) -> Files {
    f(
        TF,
        format!("data \"aws_iam_policy_document\" \"d\" {{\n  statement {{\n{body}\n  }}\n}}\n"),
    )
}

fn allow(actions: &str) -> Files {
    policy(&format!("actions = {actions}\nresources = [\"*\"]"))
}

fn trust(id: &str) -> Files {
    policy(&format!(
        "actions = [\"sts:AssumeRole\"]\nprincipals {{\n type = \"AWS\"\n identifiers = [{id}]\n}}"
    ))
}

fn deny(actions: &str, more: &str) -> Files {
    f(
        RULES,
        format!(
            r#"{{"Statement": [{{"Effect": "Deny", "Action": {actions}, "Resource": "*"{more}}}]}}"#
        ),
    )
}

fn hook(event: &str) -> String {
    format!(r#"{{"hooks": {{"{event}": [{{"hooks": [{{"type": "command", "command": "x"}}]}}]}}}}"#)
}

const SERVER: &str = "resource \"aws_instance\" \"a\" {\n  ami = \"x\"\n}\n";
const TOPIC: &str = "resource \"aws_sns_topic\" \"a\" {\n  name = \"x\"\n}\n";
const ADMIN: &str = "resource \"aws_iam_group_policy_attachment\" \"a\" {\n  policy_arn = \"arn:aws:iam::aws:policy/AdministratorAccess\"\n}\n";
const ADMIN_ARN: &str = "arn:aws:iam::aws:policy/AdministratorAccess";
const READ_ONLY: &str = "arn:aws:iam::aws:policy/ReadOnlyAccess";
const NONE: &str = "permissions: {}\n";

fn workflows() -> Vec<Case> {
    use Kind::Permission as P;
    let was = || wf(NONE, "");
    let c = |name, new, want: &[Kind]| case(name, PUBLIC, was(), new, want);
    let jobs = |a: &str, b: &str| {
        f(
            WF,
            format!("on: push\njobs:\n  a: {{runs-on: x{a}}}\n  b: {{runs-on: x{b}}}\n"),
        )
    };
    let own = ", permissions: {}";
    let one = |a: &str| f(WF, format!("on: push\njobs:\n  a: {{runs-on: x{a}}}\n"));
    let nested = format!("a: {}b", "- ".repeat(100_000));
    let bomb: String = (1..40)
        .map(|i| format!("a{i}: &a{i} [*a{0}, *a{0}, *a{0}]\n", i - 1))
        .collect();
    vec![
        c(
            "one-line write",
            wf("permissions: {contents: write}\n", ""),
            &[P],
        ),
        c("write-all", wf("permissions: write-all\n", ""), &[P]),
        c("permissions removed", wf("", ""), &[P]),
        c(
            "write in the job only",
            wf(NONE, "    permissions:\n      contents: write\n"),
            &[P],
        ),
        c("secrets: inherit", wf(NONE, "    secrets: inherit\n"), &[P]),
        c(
            "secrets['X']",
            wf(NONE, &env("${{ secrets['TOKEN'] }}")),
            &[P],
        ),
        c("secrets.X", wf(NONE, &env("${{ secrets.TOKEN }}")), &[P]),
        c(
            "toJSON(secrets)",
            wf(NONE, &env("${{ toJSON(secrets) }}")),
            &[P],
        ),
        c(
            "the token of the job",
            wf(NONE, &env("${{ secrets.GITHUB_TOKEN }}")),
            &[],
        ),
        c(
            "secrets.X in a comment",
            wf(NONE, "# ${{ secrets.X }} is not used\n"),
            &[],
        ),
        c(
            "read permission",
            wf("permissions: {contents: read}\n", ""),
            &[],
        ),
        c(
            "pull_request_target",
            f(
                WF,
                "permissions: {}\non: [pull_request_target]\njobs: {x: {runs-on: a}}\n",
            ),
            &[P],
        ),
        c(
            "write through an alias",
            wf(
                "permissions: {}\nx-p: &p {contents: write}\n",
                "    permissions: *p\n",
            ),
            &[P],
        ),
        c("not YAML", f(WF, "jobs: [\n"), &[P]),
        c("deep nesting", f(WF, nested), &[P]),
        c(
            "an alias bomb",
            f(WF, format!("a0: &a0 [x, x]\n{bomb}")),
            &[P],
        ),
        case(
            "one job loses its permissions, another never had them",
            PUBLIC,
            jobs("", own),
            jobs("", ""),
            &[P],
        ),
        case(
            "a new job without permissions beside one that has them",
            PUBLIC,
            one(own),
            jobs(own, ""),
            &[P],
        ),
        case(
            "a new job without permissions beside one without",
            PUBLIC,
            one(""),
            jobs("", ""),
            &[],
        ),
        case(
            "a new workflow without permissions",
            PRIVATE,
            vec![],
            one(""),
            &[P],
        ),
        case(
            "a new workflow that gives its job no rights",
            PUBLIC,
            vec![],
            one(own),
            &[],
        ),
        case(
            "a new workflow with one job of two without permissions",
            PUBLIC,
            vec![],
            jobs(own, ""),
            &[P],
        ),
        case(
            "issues: write in an own private repository",
            PRIVATE,
            was(),
            wf("permissions:\n  issues: write\n", ""),
            &[],
        ),
        case(
            "issues: write elsewhere",
            PUBLIC,
            was(),
            wf("permissions:\n  issues: write\n", ""),
            &[P],
        ),
        case(
            "a renamed workflow that writes",
            PUBLIC,
            wf("permissions: {contents: write}\n", ""),
            vec![(
                ".github/workflows/new.yml",
                wf("permissions: {contents: write}\n", "")[0].1.clone(),
            )],
            &[P],
        ),
    ]
}

fn cloud_rights() -> Vec<Case> {
    use Kind::Permission as P;
    let was = || allow(r#"["s3:GetObject"]"#);
    let c = |name, old, new, want: &[Kind]| case(name, PUBLIC, old, new, want);
    let local = |v: &str| {
        let mut files = allow("local.acts");
        files.push(("names.tf", format!("locals {{\n  acts = {v}\n}}\n")));
        files
    };
    let attach = |more: &str, arn: &str| {
        f(
            TF,
            format!(
                "resource \"aws_iam_role_policy_attachment\" \"a\" {{\n{more}\n  policy_arn = {arn}\n}}\n"
            ),
        )
    };
    let each = |v: &str| attach(&format!("  for_each = {v}"), "each.value");
    let either = |v: &str| attach("", &format!("var.x ? \"{v}\" : \"{READ_ONLY}\""));
    let looked_up = |by: &str| {
        let mut files = attach("", "data.aws_iam_policy.p.arn");
        files[0].1 += &format!("data \"aws_iam_policy\" \"p\" {{\n{by}\n}}\n");
        files
    };
    let looked_up_each = |name: &str| {
        looked_up(&format!(
            "  for_each = toset([\"{name}\"])\n  name = each.value"
        ))
    };
    let wrapped = |action: &str| {
        f(
            RULES,
            format!(
                r#"{{"PolicyName": "x", "PolicyDocument": {{"Statement": [{{"Effect": "Allow", "Action": "{action}", "Resource": "*"}}]}}}}"#
            ),
        )
    };
    let imported = |arn: &str| {
        let mut files = attach("", &format!("\"{arn}\""));
        files[0].1 += "import {\n  to = aws_iam_role_policy_attachment.a\n  id = \"x\"\n}\n";
        files
    };
    let dynamic = |id: &str| {
        policy(&format!(
            "actions = [\"sts:AssumeRole\"]\ndynamic \"principals\" {{\n for_each = [1]\n content {{\n type = \"AWS\"\n identifiers = [{id}]\n }}\n}}"
        ))
    };
    let deny_who = |who: &str| deny(r#""s3:PutObject""#, &format!(r#", "Principal": {who}"#));
    let deny_but = |what: &str, but: &str| {
        let resource = if what == "Resource" {
            ""
        } else {
            r#""Resource": "*", "#
        };
        f(
            RULES,
            format!(
                r#"{{"Statement": [{{"Effect": "Deny", "Action": "s3:*", {resource}"Not{what}": {but}}}]}}"#
            ),
        )
    };
    let deny_block_but = |but: &str| {
        policy(&format!(
            "effect = \"Deny\"\nactions = [\"s3:*\"]\nnot_resources = [\"{but}\"]"
        ))
    };
    let broken = |other: &str| {
        vec![
            (TF, "resource {{\n".to_string()),
            ("b.tf", other.to_string()),
        ]
    };
    let chain = |action: &str| {
        let mut files = allow("[local.l12]");
        files[0].1 += &format!("locals {{\n  l0 = \"{action}\"\n");
        files[0].1 += &(1..13)
            .map(|i| format!("  l{i} = local.l{}\n", i - 1))
            .collect::<String>();
        files[0].1 += "}\n";
        files
    };
    let grow: String = (1..9)
        .map(|i| format!("  l{i} = [{}]\n", format!("local.l{},", i - 1).repeat(100)))
        .collect();
    let import = "import {\n  to = aws_iam_group_policy_attachment.a\n  id = \"x\"\n}\n";
    vec![
        c("every action", was(), allow(r#"["*"]"#), &[P]),
        c("s3:*", was(), allow(r#"["s3:*"]"#), &[P]),
        c(
            "an action that only reads",
            was(),
            allow(r#"["s3:GetObject", "s3:ListBucket"]"#),
            &[],
        ),
        c(
            "reads secret values",
            was(),
            allow(r#"["s3:GetObject", "secretsmanager:GetSecretValue"]"#),
            &[P],
        ),
        c(
            "reads secret values by a wildcard",
            was(),
            allow(r#"["secretsmanager:Get*"]"#),
            &[P],
        ),
        c(
            "not_actions",
            was(),
            policy("not_actions = [\"iam:*\"]\nresources = [\"*\"]"),
            &[P],
        ),
        c(
            "less than the wildcard before",
            allow(r#"["s3:*"]"#),
            allow(r#"["s3:PutObject", "s3:*"]"#),
            &[],
        ),
        c(
            "more in a local",
            local(r#"["s3:PutObject"]"#),
            local(r#"["s3:PutObject", "iam:*"]"#),
            &[P],
        ),
        c("a named policy", vec![], f(TF, ADMIN), &[P]),
        c(
            "a named policy added first in for_each",
            each(&format!("toset([\"{READ_ONLY}\"])")),
            each(&format!("toset([\"{ADMIN_ARN}\", \"{READ_ONLY}\"])")),
            &[P],
        ),
        c(
            "a named policy added first in a map",
            each(&format!("{{ ro = \"{READ_ONLY}\" }}")),
            each(&format!(
                "{{ admin = \"{ADMIN_ARN}\", ro = \"{READ_ONLY}\" }}"
            )),
            &[P],
        ),
        c(
            "a named policy in the first branch",
            either("arn:aws:iam::aws:policy/Small"),
            either(ADMIN_ARN),
            &[P],
        ),
        c(
            "another named policy looked up by name",
            looked_up("  name = \"ReadOnlyAccess\""),
            looked_up("  name = \"AdministratorAccess\""),
            &[P],
        ),
        c(
            "another named policy looked up by ARN",
            looked_up(&format!("  arn = \"{READ_ONLY}\"")),
            looked_up(&format!("  arn = \"{ADMIN_ARN}\"")),
            &[P],
        ),
        c(
            "another named policy looked up in for_each",
            looked_up_each("ReadOnlyAccess"),
            looked_up_each("AdministratorAccess"),
            &[P],
        ),
        c(
            "every action in a policy file with the rules further inside",
            wrapped("s3:PutObject"),
            wrapped("*"),
            &[P],
        ),
        c(
            "a new policy file with the rules further inside",
            vec![],
            wrapped("s3:PutObject"),
            &[P],
        ),
        c(
            "a new policy file with a list of documents",
            vec![],
            f(
                RULES,
                r#"[{"Statement": [{"Effect": "Allow", "Action": "s3:PutObject", "Resource": "*"}]}]"#,
            ),
            &[P],
        ),
        c(
            "another named policy after an import",
            imported(READ_ONLY),
            imported(ADMIN_ARN),
            &[P],
        ),
        c(
            "a finished import removed",
            imported(READ_ONLY),
            attach("", &format!("\"{READ_ONLY}\"")),
            &[],
        ),
        c(
            "a deny for fewer principals",
            deny_who(r#""*""#),
            deny_who(r#"{"AWS": "arn:x:user/b"}"#),
            &[P],
        ),
        c(
            "a deny for more principals",
            deny_who(r#"{"AWS": "arn:x:user/b"}"#),
            deny_who(r#""*""#),
            &[],
        ),
        c(
            "trust in everyone by a dynamic block",
            dynamic("var.me"),
            dynamic(r#""*""#),
            &[P],
        ),
        c(
            "import of a named policy",
            vec![],
            f(TF, format!("{import}{ADMIN}")),
            &[],
        ),
        c("trust in everyone", trust("var.me"), trust(r#""*""#), &[P]),
        c(
            "a policy by jsonencode",
            vec![],
            f(
                TF,
                "resource \"aws_iam_role_policy\" \"a\" {\n  policy = jsonencode({ Statement = [{ Effect = \"Allow\", Action = \"s3:PutObject\", Resource = \"*\" }] })\n}\n",
            ),
            &[P],
        ),
        c(
            "a policy as text with a reference",
            vec![],
            f(
                TF,
                "resource \"aws_iam_role_policy\" \"a\" {\n  policy = <<EOT\n{\"Statement\": [{\"Effect\": \"Allow\", \"Action\": \"s3:PutObject\", \"Resource\": \"${aws_s3_bucket.b.arn}\"}]}\nEOT\n}\n",
            ),
            &[P],
        ),
        c(
            "a stricter deny",
            policy("effect = \"Deny\"\nactions = [\"ec2:RunInstances\"]\nresources = [\"*\"]"),
            policy(
                "effect = \"Deny\"\nactions = [\"ec2:RunInstances\", \"rds:CreateDBInstance\"]\nresources = [\"*\"]",
            ),
            &[],
        ),
        c(
            "an action taken out of a deny",
            deny(r#"["ec2:RunInstances", "rds:CreateDBInstance"]"#, ""),
            deny(r#""ec2:RunInstances""#, ""),
            &[P],
        ),
        c(
            "a condition on a deny",
            deny(r#""ec2:RunInstances""#, ""),
            deny(
                r#""ec2:RunInstances""#,
                r#", "Condition": {"Bool": {"x": "true"}}"#,
            ),
            &[P],
        ),
        c(
            "locals that multiply without end",
            was(),
            f(TF, format!("locals {{\n  l0 = \"x\"\n{grow}}}\n")),
            &[P],
        ),
        c(
            "a deny that leaves out more resources",
            deny_but("Resource", r#""arn:aws:s3:::logs-1""#),
            deny_but("Resource", r#""arn:aws:s3:::*""#),
            &[P],
        ),
        c(
            "a deny block that leaves out more resources",
            deny_block_but("arn:aws:s3:::logs-1"),
            deny_block_but("arn:aws:s3:::*"),
            &[P],
        ),
        c(
            "a deny that leaves out more principals",
            deny_but("Principal", r#"{"AWS": "arn:x:user/a"}"#),
            deny_but("Principal", r#"{"AWS": "arn:x:user/*"}"#),
            &[P],
        ),
        c(
            "a deny with ? in place of *",
            deny(r#""s3:Put*""#, ""),
            deny(r#""s3:Put?""#, ""),
            &[P],
        ),
        c(
            "a policy file that could not be read goes away",
            f(RULES, "{"),
            vec![],
            &[P],
        ),
        c(
            "a file nested too deep goes away",
            f(TF, format!("a = {}1{}\n", "[".repeat(70), "]".repeat(70))),
            vec![],
            &[P],
        ),
        c(
            "an unreadable file that stays as it is",
            broken(""),
            broken("locals {}\n"),
            &[],
        ),
        c(
            "a change behind a long chain of locals",
            chain("s3:PutObject"),
            chain("*"),
            &[P],
        ),
        c("not HCL", was(), f(TF, "resource {{\n"), &[P]),
    ]
}

fn cloud_resources() -> Vec<Case> {
    use Kind::{Cost, DataLoss, Lock};
    let c = |name, old, new, want: &[Kind]| case(name, PUBLIC, old, new, want);
    let bucket = |line: &str| {
        f(
            TF,
            format!("resource \"aws_s3_bucket\" \"b\" {{\n{line}\n}}\n"),
        )
    };
    let guard = |v: &str| bucket(&format!("lifecycle {{\n prevent_destroy = {v}\n}}"));
    let removed = |v: &str| {
        f(
            TF,
            format!(
                "removed {{\n  from = aws_sns_topic.a\n  lifecycle {{\n    destroy = {v}\n  }}\n}}\n"
            ),
        )
    };
    let retention = |mode: &str, days: u32| {
        f(
            TF,
            format!(
                "resource \"aws_s3_bucket_object_lock_configuration\" \"b\" {{\n  rule {{\n    default_retention {{\n      mode = {mode}\n      days = {days}\n    }}\n  }}\n}}\n"
            ),
        )
    };
    let (compliance, governance) = (r#""COMPLIANCE""#, r#""GOVERNANCE""#);
    let other = SERVER.replace("\"a\"", "\"b\"");
    let moved = "moved {\n  from = aws_instance.a\n  to = aws_instance.b\n}\n";
    vec![
        c("a server", vec![], f(TF, SERVER), &[Cost]),
        c(
            "an unknown provider",
            vec![],
            f(TF, "resource \"google_compute_instance\" \"a\" {\n}\n"),
            &[Cost],
        ),
        c("a free resource", vec![], f(TF, TOPIC), &[]),
        c(
            "a lock",
            vec![],
            bucket("object_lock_enabled = true"),
            &[Lock],
        ),
        c("a resource goes away", f(TF, TOPIC), f(TF, ""), &[DataLoss]),
        c(
            "removed, but kept in the cloud",
            f(TF, TOPIC),
            removed("false"),
            &[],
        ),
        c(
            "removed and destroyed",
            f(TF, TOPIC),
            removed("true"),
            &[DataLoss],
        ),
        c(
            "force_destroy",
            bucket(""),
            bucket("force_destroy = true"),
            &[DataLoss],
        ),
        c(
            "prevent_destroy dropped",
            guard("true"),
            guard("false"),
            &[DataLoss],
        ),
        c(
            "another file name",
            f(TF, SERVER),
            f("other.tf", SERVER),
            &[],
        ),
        c(
            "a moved resource",
            f(TF, SERVER),
            f(TF, format!("{moved}{}", SERVER.replace("\"a\"", "\"b\""))),
            &[],
        ),
        c(
            "moved onto a resource that was there",
            f(TF, format!("{SERVER}{other}")),
            f(TF, format!("{moved}{other}")),
            &[DataLoss],
        ),
        c(
            "a lock mode that is not known",
            retention(governance, 1),
            retention("var.mode", 1),
            &[Lock],
        ),
        c(
            "a longer lock",
            retention(compliance, 1),
            retention(compliance, 3650),
            &[Lock],
        ),
        c(
            "a longer retention that can be lifted",
            retention(governance, 1),
            retention(governance, 3650),
            &[],
        ),
    ]
}

fn claude_settings() -> Vec<Case> {
    use Kind::Permission as P;
    let c = |name, r, path, old: &str, new: &str, want: &[Kind]| {
        case(name, r, f(path, old), f(path, new), want)
    };
    let guard = |matcher: &str, arg: &str| {
        format!(
            r#"{{"hooks": {{"PreToolUse": [{{"matcher": "{matcher}", "hooks": [{{"type": "command", "command": "bash", "args": ["{arg}"]}}]}}]}}}}"#
        )
    };
    let mode = |m: &str| format!(r#"{{"permissions": {{"defaultMode": "{m}"}}}}"#);
    let rule = r#"{"permissions": {"allow": ["Bash(rm *)"]}}"#;
    let ban = r#"{"permissions": {"deny": ["Bash(rm *)"]}}"#;
    let hooks_off = r#"{"disableAllHooks": true}"#;
    vec![
        c(
            "an allow rule at home",
            HOME,
            "settings.json",
            "{}",
            rule,
            &[P],
        ),
        c(
            "settings.json that is not at home",
            PUBLIC,
            "settings.json",
            "{}",
            rule,
            &[],
        ),
        c(
            "any hook at home",
            HOME,
            "settings.json",
            "{}",
            &hook("Stop"),
            &[P],
        ),
        c(
            "a hook that can allow",
            PUBLIC,
            CLAUDE,
            "{}",
            &hook("PermissionRequest"),
            &[P],
        ),
        c(
            "a hook that formats",
            PUBLIC,
            CLAUDE,
            "{}",
            &hook("PostToolUse"),
            &[],
        ),
        c(
            "a hook that can allow removed",
            PUBLIC,
            CLAUDE,
            &hook("PreToolUse"),
            "{}",
            &[P],
        ),
        c(
            "a hook that formats removed",
            PUBLIC,
            CLAUDE,
            &hook("PostToolUse"),
            "{}",
            &[],
        ),
        c(
            "any hook removed at home",
            HOME,
            "settings.json",
            &hook("Stop"),
            "{}",
            &[P],
        ),
        case(
            "a settings file with a hook deleted",
            PUBLIC,
            f(CLAUDE, hook("PreToolUse")),
            vec![],
            &[P],
        ),
        c("a deny rule removed", PUBLIC, CLAUDE, ban, "{}", &[P]),
        c(
            "a looser mode",
            PUBLIC,
            CLAUDE,
            &mode("acceptEdits"),
            &mode("auto"),
            &[P],
        ),
        c(
            "a hard deny list without the built-in rules",
            HOME,
            "settings.json",
            "{}",
            r#"{"autoMode": {"hard_deny": ["a"]}}"#,
            &[P],
        ),
        c(
            "a soft deny list without the built-in rules",
            HOME,
            "settings.json",
            "{}",
            r#"{"autoMode": {"soft_deny": []}}"#,
            &[P],
        ),
        c(
            "a deny list with the built-in rules",
            HOME,
            "settings.json",
            "{}",
            r#"{"autoMode": {"hard_deny": ["$defaults", "a"]}}"#,
            &[],
        ),
        c(
            "other arguments of a hook",
            PUBLIC,
            CLAUDE,
            &guard("Bash", "a.sh"),
            &guard("Bash", "b.sh"),
            &[P],
        ),
        c(
            "a wider matcher of a hook",
            PUBLIC,
            CLAUDE,
            &guard("Bash", "a.sh"),
            &guard("*", "a.sh"),
            &[P],
        ),
        c(
            "a stricter mode",
            PUBLIC,
            CLAUDE,
            &mode("auto"),
            &mode("acceptEdits"),
            &[],
        ),
        c(
            "a plugin",
            PUBLIC,
            CLAUDE,
            "{}",
            r#"{"enabledPlugins": {"a@b": true}}"#,
            &[P],
        ),
        c(
            "an MCP server",
            PUBLIC,
            CLAUDE,
            "{}",
            r#"{"enabledMcpjsonServers": ["a"]}"#,
            &[P],
        ),
        c(
            "all hooks turned off",
            PUBLIC,
            CLAUDE,
            "{}",
            hooks_off,
            &[P],
        ),
        case(
            "a new settings file that turns all hooks off",
            PUBLIC,
            vec![],
            f(CLAUDE, hooks_off),
            &[P],
        ),
        c(
            "all hooks turned on again",
            PUBLIC,
            CLAUDE,
            hooks_off,
            "{}",
            &[],
        ),
        c(
            "all hooks that stay off",
            PUBLIC,
            CLAUDE,
            hooks_off,
            r#"{"disableAllHooks": true, "model": "a"}"#,
            &[],
        ),
        c(
            "a hook switch that is not a boolean",
            PUBLIC,
            CLAUDE,
            "{}",
            r#"{"disableAllHooks": "true"}"#,
            &[P],
        ),
        c("not JSON", PUBLIC, CLAUDE, "{}", "{", &[P]),
    ]
}

fn migrations() -> Vec<Case> {
    use Kind::DataLoss;
    let sql = "db/2.sql";
    let c = |name, path, old: &str, new: &str, want: &[Kind]| {
        case(name, PUBLIC, f(path, old), f(path, new), want)
    };
    vec![
        c(
            "drop table in lower case",
            sql,
            "",
            "drop  table users;\n",
            &[DataLoss],
        ),
        c(
            "drop column",
            sql,
            "",
            "ALTER TABLE a DROP COLUMN b;\n",
            &[DataLoss],
        ),
        c("truncate", sql, "", "TRUNCATE TABLE a;\n", &[DataLoss]),
        c(
            "an ordinary delete",
            sql,
            "",
            "DELETE FROM a WHERE id = 1;\n",
            &[],
        ),
        c(
            "a name that only looks like it",
            sql,
            "",
            "SELECT backdrop table_a, drop tables;\n",
            &[],
        ),
        c(
            "a line that was there",
            sql,
            "DROP TABLE a;\n",
            "-- old\nDROP TABLE a;\n",
            &[],
        ),
        c("in a document", "docs/a.sql", "", "DROP TABLE a;\n", &[]),
    ]
}

#[test]
fn workflows_hit_when_they_can_do_more() {
    check(&workflows());
}

#[test]
fn cloud_files_hit_when_they_give_more_rights() {
    check(&cloud_rights());
}

#[test]
fn cloud_files_hit_on_loss_cost_and_locks() {
    check(&cloud_resources());
}

#[test]
fn claude_settings_hit_when_they_allow_more() {
    check(&claude_settings());
}

#[test]
fn migrations_hit_when_they_drop_data() {
    check(&migrations());
}

#[test]
fn what_the_base_gained_since_is_not_part_of_the_change() {
    let s = Sandbox::new();
    let (fork, base, head) = (f("a", ""), f(TF, SERVER), f("a", "x"));
    let on = |b: &str| Some(b.to_string());
    let commits = [
        ("fork".to_string(), None, &fork),
        ("base".to_string(), on("fork"), &base),
        ("head".to_string(), on("fork"), &head),
    ];
    let dir = write_repo(&s, &commits);
    assert_eq!(hits(&dir, "base", "head", PUBLIC).unwrap(), []);
    // the same two commits the other way round do hit
    assert_eq!(hits(&dir, "head", "base", PUBLIC).unwrap().len(), 1);
}

#[test]
fn a_commit_that_git_does_not_know_is_an_error() {
    let s = Sandbox::new();
    let dir = write_repo(&s, &[("main".to_string(), None, &f("a", ""))]);
    assert!(hits(&dir, "main", "0123456789", PUBLIC).is_err());
}
