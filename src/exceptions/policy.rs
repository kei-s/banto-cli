//! Cloud access rules (IAM policy documents): what they allow, what they deny, and which rule covers another.

use std::fmt;

use serde_json::Value;

use super::hcl_value::{Budget, list, plain};

/// Stands for the actions or the resources that a rule with `NotAction` or `NotResource` reaches.
const ALL_BUT: &str = "* (all but the listed ones)";

/// The action of a rule without a resource (a trust rule).
const NO_RESOURCE: &str = "-";

/// Actions that read secret values, although their names start like the ones that only read.
const SECRET_READS: [&str; 6] = [
    "secretsmanager:GetSecretValue",
    "secretsmanager:BatchGetSecretValue",
    "ssm:GetParameter",
    "ssm:GetParameters",
    "ssm:GetParametersByPath",
    "ssm:GetParameterHistory",
];

/// Something that someone may do.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Grant {
    Allow(Rule),
    /// Who a rule trusts.
    Trust {
        kind: String,
        id: String,
        condition: String,
    },
    /// A named policy that is attached to someone.
    Attached(String),
    /// An action that a Deny with `NotAction` leaves out.
    LeftOut(String),
    /// A rule that cannot be read; it counts by its text.
    Unread(String),
}

/// Something that holds rights back.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Ban {
    Deny(Rule),
    /// An action that an Allow with `NotAction` leaves out.
    LeftOut(String),
    /// The upper limit of the rights of a role or user.
    Boundary(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Rule {
    action: String,
    resource: String,
    conditional: bool,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.action)?;
        if self.resource != NO_RESOURCE {
            write!(f, " on {}", self.resource)?;
        }
        if self.conditional {
            f.write_str(" (with a condition)")?;
        }
        Ok(())
    }
}

impl fmt::Display for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Grant::Allow(r) => write!(f, "allows {r}"),
            Grant::Trust { kind, id, .. } => write!(f, "trusts {kind} {id}"),
            Grant::Attached(name) => write!(f, "attaches the policy {name}"),
            Grant::LeftOut(a) => write!(f, "a deny rule leaves out {a}"),
            Grant::Unread(t) => write!(f, "cannot read the policy {t}"),
        }
    }
}

impl fmt::Display for Ban {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ban::Deny(r) => write!(f, "no longer denies {r}"),
            Ban::LeftOut(a) => write!(f, "an allow rule no longer leaves out {a}"),
            Ban::Boundary(b) => write!(f, "removes the permissions boundary {b}"),
        }
    }
}

impl Rule {
    /// Whether this rule reaches everything that `other` does.
    fn covers(&self, other: &Rule, budget: &Budget) -> bool {
        budget.spend(1)
            && (!self.conditional || other.conditional)
            && fits(&self.action, &other.action, budget)
            && fits(&self.resource, &other.resource, budget)
    }
}

impl Grant {
    pub fn covers(&self, other: &Grant, budget: &Budget) -> bool {
        match (self, other) {
            (Grant::Allow(a), Grant::Allow(b)) => a.covers(b, budget),
            (
                Grant::Trust {
                    kind,
                    id,
                    condition,
                },
                Grant::Trust {
                    kind: k,
                    id: i,
                    condition: c,
                },
            ) => (condition.is_empty() || condition == c) && kind == k && fits(id, i, budget),
            (Grant::LeftOut(a), Grant::LeftOut(b)) => fits(a, b, budget),
            _ => false,
        }
    }

    /// The same right without its condition (None when it has none).
    pub fn without_condition(&self) -> Option<Grant> {
        match self {
            Grant::Allow(r) if r.conditional => Some(Grant::Allow(Rule {
                conditional: false,
                ..r.clone()
            })),
            _ => None,
        }
    }

    /// Whether an Allow with `NotAction` gave this right.
    pub fn is_all_but(&self) -> bool {
        matches!(self, Grant::Allow(r) if r.action == ALL_BUT)
    }
}

impl Ban {
    pub fn covers(&self, other: &Ban, budget: &Budget) -> bool {
        match (self, other) {
            (Ban::Deny(a), Ban::Deny(b)) => a.covers(b, budget),
            _ => false,
        }
    }
}

/// Whether the pattern (`*` any run, `?` one sign) matches the text. False once the budget is used up, so that a right
/// that was not compared counts as new.
fn fits(pattern: &str, text: &str, budget: &Budget) -> bool {
    if !pattern.contains(['*', '?']) {
        return pattern.eq_ignore_ascii_case(text);
    }
    budget.spend(pattern.len() * text.len()) && crate::guard::glob(pattern, text)
}

/// An action that reads and gives away no secret value.
fn only_reads(action: &str, budget: &Budget) -> bool {
    let Some((service, verb)) = action.split_once(':') else {
        return false;
    };
    let plain_service = !service.is_empty()
        && service
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    plain_service
        && ["Get", "List", "Describe", "View"]
            .iter()
            .any(|v| verb.starts_with(v))
        && !SECRET_READS.iter().any(|s| fits(action, s, budget))
}

/// One statement of a policy.
#[derive(Debug, Default)]
pub(super) struct Statement {
    pub effect: String,
    pub actions: Vec<String>,
    pub not_actions: Vec<String>,
    pub resources: Vec<String>,
    pub not_resources: Vec<String>,
    /// Kind (`AWS`, `Service`, …) and ID.
    pub principals: Vec<(String, String)>,
    /// Empty when there is none.
    pub condition: String,
}

impl Statement {
    /// The statements of a policy document. None when `doc` is not one; a statement that is not an object is an Err with
    /// its text.
    pub fn of_document(doc: &Value) -> Option<Vec<Result<Statement, String>>> {
        let all = match doc.as_object()?.get("Statement")? {
            Value::Array(a) => &a[..],
            one => std::slice::from_ref(one),
        };
        Some(all.iter().map(Statement::of_json).collect())
    }

    fn of_json(s: &Value) -> Result<Statement, String> {
        if !s.is_object() {
            return Err(plain(s));
        }
        let mut principals = Vec::new();
        match s.get("Principal") {
            None | Some(Value::Null) => {}
            Some(Value::Object(kinds)) => {
                for (kind, ids) in kinds {
                    principals.extend(list(Some(ids)).into_iter().map(|i| (kind.clone(), i)));
                }
            }
            Some(other) => principals.push(("anyone".to_string(), plain(other))),
        }
        if let Some(p) = s.get("NotPrincipal") {
            principals.push(("everyone except".to_string(), plain(p)));
        }
        Ok(Statement {
            effect: s.get("Effect").map(plain).unwrap_or_default(),
            actions: list(s.get("Action")),
            not_actions: list(s.get("NotAction")),
            resources: list(s.get("Resource")),
            not_resources: list(s.get("NotResource")),
            principals,
            condition: match s.get("Condition") {
                None | Some(Value::Null) => String::new(),
                Some(c) => c.to_string(),
            },
        })
    }

    /// What the statement gives and what it holds back.
    pub fn rights(self, budget: &Budget) -> (Vec<Grant>, Vec<Ban>) {
        let (mut grants, mut bans) = (Vec::new(), Vec::new());
        let deny = self.effect == "Deny";
        let mut resources = self.resources;
        if !self.not_resources.is_empty() {
            resources.push(format!("{ALL_BUT}: {}", self.not_resources.join(", ")));
        } else if resources.is_empty() {
            resources.push(NO_RESOURCE.to_string());
        }
        let mut actions = self.actions;
        if !self.not_actions.is_empty() {
            actions.push(ALL_BUT.to_string());
        }
        for action in &actions {
            let trust = action.starts_with("sts:AssumeRole") && !self.principals.is_empty();
            if !deny && (trust || only_reads(action, budget)) {
                continue;
            }
            for resource in &resources {
                // many actions times many resources
                if !budget.spend(action.len() + resource.len() + 64) {
                    return (grants, bans);
                }
                let rule = Rule {
                    action: action.clone(),
                    resource: resource.clone(),
                    conditional: !self.condition.is_empty(),
                };
                if deny {
                    bans.push(Ban::Deny(rule));
                } else {
                    grants.push(Grant::Allow(rule));
                }
            }
        }
        if deny {
            grants.extend(self.not_actions.into_iter().map(Grant::LeftOut));
        } else {
            bans.extend(self.not_actions.into_iter().map(Ban::LeftOut));
            for (kind, id) in self.principals {
                if kind != "Service" {
                    let condition = self.condition.clone();
                    grants.push(Grant::Trust {
                        kind,
                        id,
                        condition,
                    });
                }
            }
        }
        (grants, bans)
    }
}
