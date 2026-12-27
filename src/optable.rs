//! The built-in table of operations that need the user's approval whatever the config says: a command that deletes what
//! cannot come back, publishes, costs money, or changes secrets or loosens a branch protection. [`op`] takes the words of
//! one command and gives its always-ask category; the gate is in `pretool` (who runs it, what is asked, what is approved).
//!
//! It is a guard against slips, not against an attacker: what a script, a variable or another tool runs is not seen. A
//! wrong stop costs the user a question, so what can be made again (caches, build output, a work branch, a closed PR) is
//! left out, and so are the forms that only show what they would do (`--dry-run`).

use crate::pretool::{GhApi, basename, gh_api_args, git_push_specs, positionals};

pub const DATA_DELETE: &str = "data-delete";
pub const EXTERNAL_PUBLISH: &str = "external-publish";
pub const BILLING: &str = "billing";
pub const SECRETS_PERMS: &str = "secrets-perms";

/// An operation of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Op {
    /// the always-ask category (an id of `config::ASK_ITEMS`)
    pub category: &'static str,
    /// the command and what it does, in one line
    pub why: String,
}

impl Op {
    fn new(category: &'static str, why: impl Into<String>) -> Op {
        Op {
            category,
            why: why.into(),
        }
    }
}

/// Looks one command up. `words` starts at the command name (after assignments and wrappers).
pub fn op(words: &[String]) -> Option<Op> {
    let (head, args) = words.split_first()?;
    if has(args, &["--help"]) {
        return None;
    }
    match basename(head).as_str() {
        "gh" => gh(args),
        "git" => git(args),
        "aws" => aws(args),
        "gcloud" => gcloud(args),
        h @ ("terraform" | "tofu") => terraform(h, args),
        h if h.starts_with("python") && args.first().is_some_and(|a| a == "-m") => op(&args[1..]),
        h => publish(h, args),
    }
}

/// Whether one of the options is there, alone or as `<option>=<value>`.
fn has(args: &[String], opts: &[&str]) -> bool {
    args.iter()
        .any(|a| opts.contains(&a.split_once('=').map_or(a.as_str(), |(k, _)| k)))
}

/// The first two positional words (a command group and its subcommand).
fn first_two<'a>(args: &'a [String], vflags: &[&str]) -> (&'a str, &'a str) {
    let pos = positionals(args, vflags);
    let at = |i: usize| pos.get(i).copied().unwrap_or_default();
    (at(0), at(1))
}

fn gh(args: &[String]) -> Option<Op> {
    match first_two(args, &["-R", "--repo"]) {
        ("api", _) => gh_api(args),
        ("repo", "delete") => Some(Op::new(DATA_DELETE, "gh repo delete deletes a repository")),
        ("release", s @ ("delete" | "delete-asset")) => Some(Op::new(
            DATA_DELETE,
            format!("gh release {s} deletes from a release"),
        )),
        ("release", s @ ("create" | "new" | "edit" | "upload")) => Some(Op::new(
            EXTERNAL_PUBLISH,
            format!("gh release {s} publishes"),
        )),
        ("repo", "create" | "new") if has(args, &["--public"]) => Some(Op::new(
            EXTERNAL_PUBLISH,
            "gh repo create --public publishes",
        )),
        ("repo", "edit") if has(args, &["--visibility"]) => Some(Op::new(
            EXTERNAL_PUBLISH,
            "gh repo edit --visibility changes who can read the repository",
        )),
        ("gist", "create" | "new") => Some(Op::new(EXTERNAL_PUBLISH, "gh gist create publishes")),
        ("codespace" | "cs", "create") => Some(Op::new(BILLING, "gh codespace create costs money")),
        (g @ ("secret" | "variable"), s) if !matches!(s, "" | "list" | "ls" | "get") => {
            Some(Op::new(SECRETS_PERMS, format!("gh {g} {s} changes it")))
        }
        _ => None,
    }
}

fn gh_api(args: &[String]) -> Option<Op> {
    let api: GhApi<'_> = gh_api_args(args);
    if !api.writes() || api.path == "graphql" {
        return None;
    }
    let what = format!("gh api {} {}", api.method, api.path);
    let rest = api.in_repo();
    let changes = matches!(api.method.as_str(), "PUT" | "PATCH" | "DELETE");
    match rest.as_slice() {
        [] if api.method == "DELETE" => {
            return Some(Op::new(DATA_DELETE, format!("{what} deletes a repository")));
        }
        ["releases", "generate-notes"] | ["contents" | "git", ..] => return None,
        ["releases", ..] if api.method == "DELETE" => {
            return Some(Op::new(
                DATA_DELETE,
                format!("{what} deletes from a release"),
            ));
        }
        ["releases", ..] => return Some(Op::new(EXTERNAL_PUBLISH, format!("{what} publishes"))),
        ["branches", _, tail @ ..] if changes && tail.contains(&"protection") => {
            return Some(Op::new(
                SECRETS_PERMS,
                format!("{what} can loosen a branch protection"),
            ));
        }
        _ => {}
    }
    if changes && matches!(rest.as_slice(), [.., "rulesets", _]) {
        return Some(Op::new(
            SECRETS_PERMS,
            format!("{what} can loosen a branch protection"),
        ));
    }
    if rest.iter().any(|s| matches!(*s, "secrets" | "variables")) {
        return Some(Op::new(
            SECRETS_PERMS,
            format!("{what} changes a secret or a variable"),
        ));
    }
    let visibility = api
        .values
        .iter()
        .any(|v| matches!(v.split('=').next(), Some("visibility" | "private")));
    if visibility {
        return Some(Op::new(
            EXTERNAL_PUBLISH,
            format!("{what} changes who can read the repository"),
        ));
    }
    None
}

/// A push of a tag (a release is often built from it). A tag named without `refs/tags/` looks like a branch: not seen.
/// Deleting a tag is no hit: it can be pushed again.
fn git(args: &[String]) -> Option<Op> {
    let (opts, specs) = git_push_specs(args)?;
    let short = |c: char| {
        opts.iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(c))
    };
    if has(opts, &["--dry-run", "--delete"]) || short('n') || short('d') {
        return None;
    }
    let tag_ref = |spec: &&str| {
        let (src, dst) = spec.split_once(':').unwrap_or((spec, spec));
        !src.is_empty() && (dst.starts_with("refs/tags/") || dst.starts_with("tags/"))
    };
    (has(opts, &["--tags", "--follow-tags"])
        || specs.iter().any(tag_ref)
        || specs.first() == Some(&"tag"))
    .then(|| Op {
        category: EXTERNAL_PUBLISH,
        why: "git push of a tag publishes it".into(),
    })
}

/// The global options of `aws` that take the next word.
const AWS_VFLAGS: &[&str] = &[
    "--region",
    "--profile",
    "--output",
    "--query",
    "--endpoint-url",
    "--color",
    "--ca-bundle",
    "--cli-read-timeout",
    "--cli-connect-timeout",
    "--cli-binary-format",
];

/// What costs money while it only exists: the service and the start of the operation (a name that ends with `$` is the
/// whole operation). `exceptions::cost` has the same kinds by their Terraform names, which do not map to these by a rule.
const AWS_PRICED: &[(&str, &[&str])] = &[
    (
        "ec2",
        &[
            "run-instances",
            "create-nat-gateway",
            "allocate-address",
            "allocate-hosts",
            "create-volume",
            "create-fleet",
            "request-spot-",
            "create-vpn-connection$",
            "create-transit-gateway$",
        ],
    ),
    (
        "rds",
        &[
            "create-db-instance",
            "create-db-cluster$",
            "create-db-proxy$",
        ],
    ),
    ("elasticache", &["create-"]),
    ("eks", &["create-cluster", "create-nodegroup"]),
    ("ecs", &["create-service"]),
    ("elb", &["create-load-balancer$"]),
    ("elbv2", &["create-load-balancer$"]),
    ("opensearch", &["create-domain"]),
    ("redshift", &["create-cluster$"]),
    ("kafka", &["create-cluster"]),
    ("mq", &["create-broker"]),
    ("autoscaling", &["create-auto-scaling-group"]),
    ("fsx", &["create-file-system"]),
    ("kinesis", &["create-stream"]),
    ("sagemaker", &["create-endpoint$"]),
    ("workspaces", &["create-workspaces$"]),
    ("network-firewall", &["create-firewall$"]),
    ("acm-pca", &["create-certificate-authority$"]),
    ("cloudhsmv2", &["create-hsm"]),
    ("savingsplans", &["create-savings-plan"]),
    (
        "route53domains",
        &["register-domain", "renew-domain", "transfer-domain$"],
    ),
];

fn aws(args: &[String]) -> Option<Op> {
    let (service, name) = first_two(args, AWS_VFLAGS);
    // help is a command only in the place of the operation or right after it, not as the value of an option
    let help = name == "help" || args.windows(2).any(|w| w[0] == name && w[1] == "help");
    if help || has(args, &["--dry-run", "--dryrun"]) {
        return None;
    }
    let what = format!("aws {service} {name}");
    let starts = |heads: &[&str]| heads.iter().any(|h| name.starts_with(h));
    if starts(&["delete-", "terminate-", "purge-", "deregister-"])
        || name == "schedule-key-deletion"
        || (service == "s3"
            && (matches!(name, "rm" | "rb") || (name == "sync" && has(args, &["--delete"]))))
    {
        return Some(Op::new(DATA_DELETE, format!("{what} deletes")));
    }
    if (matches!(service, "ses" | "sesv2") && starts(&["send-"]))
        || (service == "sns" && matches!(name, "publish" | "publish-batch"))
    {
        return Some(Op::new(EXTERNAL_PUBLISH, format!("{what} sends a message")));
    }
    let priced = AWS_PRICED
        .iter()
        .filter(|(s, _)| *s == service)
        .flat_map(|(_, ops)| *ops)
        .any(|o| match o.strip_suffix('$') {
            Some(whole) => name == whole,
            None => name.starts_with(o),
        });
    (priced || service == "ce" || starts(&["purchase-"])).then(|| Op {
        category: BILLING,
        why: format!("{what} costs money"),
    })
}

fn gcloud(args: &[String]) -> Option<Op> {
    let pos = positionals(args, &["--project", "--account", "--configuration"]);
    let i = pos.iter().position(|w| *w == "delete")?;
    Some(Op::new(
        DATA_DELETE,
        format!("gcloud {} deletes", pos[..=i].join(" ")),
    ))
}

fn terraform(head: &str, args: &[String]) -> Option<Op> {
    let destroys = has(args, &["-destroy", "--destroy"]);
    match first_two(args, &[]).0 {
        "destroy" => Some(Op::new(DATA_DELETE, format!("{head} destroy deletes"))),
        "apply" if destroys => Some(Op::new(
            DATA_DELETE,
            format!("{head} apply -destroy deletes"),
        )),
        "apply" => Some(Op::new(
            BILLING,
            format!("{head} apply makes resources whose cost the command does not show"),
        )),
        _ => None,
    }
}

/// Publishing to a package or image registry.
fn publish(head: &str, args: &[String]) -> Option<Op> {
    const VFLAGS: &[&str] = &[
        "-w",
        "--workspace",
        "--prefix",
        "--filter",
        "-F",
        "-C",
        "--dir",
        "--cwd",
        "--directory",
        "--project",
        "--manifest-path",
        "-p",
        "--package",
        "--config",
        "--context",
        "-Z",
    ];
    let mut pos = positionals(args, VFLAGS);
    pos.retain(|w| !w.starts_with('+')); // the toolchain of cargo
    let sub = match (head, pos.as_slice()) {
        ("npm" | "pnpm" | "yarn" | "bun" | "cargo" | "uv", ["publish", ..]) => "publish",
        ("yarn", ["npm", "publish", ..] | ["workspace", _, "publish", ..])
        | ("yarn", ["workspace", _, "npm", "publish", ..]) => "publish",
        ("gem", ["push", ..]) | ("docker", ["push", ..] | ["image", "push", ..]) => "push",
        ("twine", ["upload", ..]) => "upload",
        _ => return None,
    };
    let dry = has(args, &["--dry-run"]) || (head == "cargo" && has(args, &["-n"]));
    (!dry).then(|| Op {
        category: EXTERNAL_PUBLISH,
        why: format!("{head} {sub} publishes"),
    })
}
